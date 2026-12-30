//! Amazon ECR through a role the platform team owns. Sessions are assumed for each use and
//! never stored; there is no static access key anywhere.
use anyhow::{Context, Result, bail, ensure};
use aws_config::{BehaviorVersion, Region, SdkConfig};
use aws_sdk_ecr::{
    config::{Credentials, SharedCredentialsProvider},
    error::{DisplayErrorContext, ProvideErrorMetadata},
    types::ImageIdentifier,
};
use veyra_agent_protocol::{Check, Verdict::*};

pub struct Connection<'a> {
    pub role_arn: &'a str,
    pub account_id: &'a str,
    pub region: &'a str,
    pub external_id: &'a str,
    pub repositories: &'a [String],
}

/// Account in `arn:aws:iam::<account>:role/<name>`.
pub fn role_account(arn: &str) -> Option<&str> {
    let mut parts = arn.splitn(6, ':');
    let (p, partition, iam, region) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let (account, role) = (parts.next()?, parts.next()?);
    let plain = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+=,.@_/-".contains(&b));
    (p == "arn"
        && partition.starts_with("aws")
        && iam == "iam"
        && region.is_empty()
        && account.len() == 12
        && account.bytes().all(|b| b.is_ascii_digit())
        && role.strip_prefix("role/").is_some_and(|r| !r.is_empty() && plain(r)))
    .then_some(account)
}

impl Connection<'_> {
    pub fn host(&self) -> String {
        let suffix = if self.region.starts_with("cn-") { ".cn" } else { "" };
        format!("{}.dkr.ecr.{}.amazonaws.com{suffix}", self.account_id, self.region)
    }

    async fn own(&self) -> SdkConfig {
        aws_config::defaults(BehaviorVersion::latest()).region(Region::new(self.region.to_owned())).load().await
    }

    async fn assume(&self) -> Result<SdkConfig> {
        let own = self.own().await;
        let r = aws_sdk_sts::Client::new(&own)
            .assume_role()
            .role_arn(self.role_arn)
            .role_session_name("veyra-registry")
            .external_id(self.external_id)
            .duration_seconds(900)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("{}", DisplayErrorContext(e)))?;
        let c = r.credentials().context("STS returned no credentials")?;
        let session = Credentials::new(c.access_key_id(), c.secret_access_key(), Some(c.session_token().into()), None, "veyra");
        Ok(own.into_builder().credentials_provider(SharedCredentialsProvider::new(session)).build())
    }

    /// The digest behind a tag, or confirmation that a digest exists. Only for allowed repositories.
    pub async fn resolve(&self, image: &str, digest: Option<&str>) -> Result<String> {
        let name = image.strip_prefix(&format!("{}/", self.host())).with_context(|| format!("{image} is not in {}", self.host()))?;
        let (repository, tag) = match name.rsplit_once(':') {
            Some((r, t)) => (r, Some(t)),
            None => (name, None),
        };
        ensure!(self.repositories.iter().any(|r| r == repository), "repository {repository} is not on the allowlist");
        let id = match (digest, tag) {
            (Some(d), _) => ImageIdentifier::builder().image_digest(d).build(),
            (None, Some(t)) => ImageIdentifier::builder().image_tag(t).build(),
            (None, None) => bail!("the image needs a tag"),
        };
        let ecr = aws_sdk_ecr::Client::new(&self.assume().await?);
        let found = ecr.describe_images().repository_name(repository).image_ids(id).send().await;
        let found = found.map_err(|e| anyhow::anyhow!("{image}: {}", e.message().unwrap_or("ECR did not answer")))?;
        let digest = found.image_details().first().and_then(|d| d.image_digest()).context("ECR returned no digest")?;
        Ok(format!("{}/{repository}@{digest}", self.host()))
    }

    /// Checks that the role can be assumed, reads exactly what it should, and has no hold on EKS.
    pub async fn verify(&self) -> Vec<Check> {
        const TRUST: &str = "Let the worker's identity assume the role, with this connection's External ID in the trust policy.";
        let mut checks = Vec::new();
        let own = aws_sdk_sts::Client::new(&self.own().await).get_caller_identity().send().await;
        let principal = own.ok().and_then(|i| i.arn().map(str::to_owned));
        checks.push(match &principal {
            Some(arn) => Check::new("Worker identity", Pass, format!("the worker runs as {arn}"), ""),
            None => Check::new("Worker identity", Fail, "the worker has no AWS identity", "Give the worker a workload identity, such as IRSA or EKS Pod Identity."),
        });
        let session = match self.assume().await {
            Ok(s) => s,
            Err(e) => {
                checks.push(Check::new("Assume role", Fail, format!("{e:#}"), TRUST));
                return checks;
            }
        };
        let identity = aws_sdk_sts::Client::new(&session).get_caller_identity().send().await;
        let account = identity.ok().and_then(|i| i.account().map(str::to_owned));
        checks.push(match account.as_deref() {
            Some(a) if a == self.account_id => Check::new("Assume role", Pass, format!("session in account {a}"), ""),
            other => Check::new("Assume role", Fail, format!("the session is in account {}", other.unwrap_or("unknown")), TRUST),
        });
        let ecr = aws_sdk_ecr::Client::new(&session);
        for r in self.repositories {
            let name = format!("Read {r}");
            checks.push(match ecr.describe_images().repository_name(r).max_results(1).send().await {
                Ok(_) => Check::new(&name, Pass, "image metadata is readable", ""),
                Err(e) => Check::new(&name, Fail, e.message().unwrap_or("ECR did not answer"), "Allow ecr:DescribeImages for this repository in the role's policy."),
            });
        }
        // The role must be useless against the cluster itself.
        checks.push(match aws_sdk_eks::Client::new(&session).list_clusters().max_results(1).send().await {
            Ok(_) => Check::new("No EKS access", Fail, "the role can list EKS clusters", "Remove every eks: permission from this role."),
            Err(e) if e.code().is_some_and(|c| c.contains("AccessDenied")) => Check::new("No EKS access", Pass, "EKS refused the role", ""),
            Err(e) => Check::new("No EKS access", Unknown, e.message().unwrap_or("EKS did not answer"), "Check the network path from the worker to the EKS API, then test again."),
        });
        checks
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn role_arns() {
        assert_eq!(super::role_account("arn:aws:iam::123456789012:role/team/veyra-ecr"), Some("123456789012"));
        for bad in ["arn:aws:iam::123:role/x", "arn:aws:iam::123456789012:user/x", "arn:aws:iam::123456789012:role/", "arn:aws:iam::123456789012:role/a b", "x"] {
            assert_eq!(super::role_account(bad), None, "{bad}");
        }
    }
}
