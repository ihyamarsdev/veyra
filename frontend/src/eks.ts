import type { Check, Cluster, Registry } from './api'

/* Files for the platform team's own repositories. Veyra shows them and never applies them.
   What is still missing stays in capitals. */

const q = (s: string) => JSON.stringify(s)
const list = (items: string[]) => `[${items.map(q).join(', ')}]`

export const registryHost = (r: Registry) => `${r.account_id}.dkr.ecr.${r.region}.amazonaws.com${r.region.startsWith('cn-') ? '.cn' : ''}`

/** The worker's role, read from the last test. STS names the session; a trust policy needs the role. */
export function workerRole(checks: Check[]) {
  const m = checks.find((c) => c.name === 'Worker identity')?.message.match(/arn:(aws[\w-]*):(?:sts|iam)::(\d{12}):(assumed-role|role|user)\/(\S+)/)
  if (!m) return null
  return m[3] === 'assumed-role' ? `arn:${m[1]}:iam::${m[2]}:role/${m[4].split('/')[0]}` : m[0]
}

export function terraform(r: Registry) {
  const partition = r.role_arn.split(':')[1]
  return `# Copy deploy/terraform/ecr-role from the Veyra repository next to this file.
module "veyra_ecr" {
  source = "./ecr-role"

  name                  = ${q(r.role_arn.split('/').at(-1)!)}
  trusted_principal_arn = ${q(workerRole(r.checks) ?? 'VEYRA_WORKER_ROLE_ARN')}
  external_id           = ${q(r.external_id)}
  repository_arns = [
${r.repositories.map((n) => `    ${q(`arn:${partition}:ecr:${r.region}:${r.account_id}:repository/${n}`)},`).join('\n')}
  ]
}
`
}

export type Install = { gateway: string; gateway_namespace: string; digest: string; chart: string; staging: string[]; doppler_project: string; doppler_config: string; namespaces: boolean }

export const values = (c: Cluster, r: Registry, i: Install, url: string) => `veyra:
  url: ${q(url)}
  clusterId: ${q(c.id)}
image:
  repository: ${q(`${registryHost(r)}/veyra-agent`)}
  digest: ${q(i.digest || 'sha256:AGENT_DIGEST')}
preview:
  domain: ${q(c.preview_domain)}
# An existing Gateway. The chart installs no Gateway, CRD, cert-manager or webhook.
gateway:
  name: ${q(i.gateway || 'GATEWAY')}
  namespace: ${q(i.gateway_namespace || 'GATEWAY_NAMESPACE')}
workloads:
  allowedImages: ${list(r.repositories.map((n) => `${registryHost(r)}/${n}`))}
# With both amd64 and arm64 nodes, images for one of them need:
#   nodeSelector: {kubernetes.io/arch: amd64}
# For previews with a database, name a storage class whose reclaim policy is Delete, and add your
# mirror of the postgres or redis image to allowedImages.
databases:
  storageClasses: []
verification:
  stagingEndpoints: ${list(i.staging)}
${i.namespaces ? '# Lets Veyra add and remove namespaces that start with veyra-preview-, and no others.\nprovisioner:\n  enabled: true\n' : ''}`

export const kustomization = (i: Install) => `apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
helmCharts:
  - name: veyra-agent
    version: 0.3.2
    repo: ${q(i.chart || 'CHART_REPOSITORY')}
    releaseName: veyra-agent
    namespace: veyra
    valuesFile: values.yaml
resources:
  - doppler-secret.yaml
`

export const doppler = (i: Install) => `apiVersion: secrets.doppler.com/v1alpha1
kind: DopplerSecret
metadata:
  name: veyra-enrollment
  namespace: doppler-operator-system
spec:
  tokenSecret:
    name: DOPPLER_SERVICE_TOKEN_SECRET
    namespace: DOPPLER_SERVICE_TOKEN_NAMESPACE
  project: ${q(i.doppler_project || 'DOPPLER_PROJECT')}
  config: ${q(i.doppler_config || 'DOPPLER_CONFIG')}
  # Allowlist: a config inherits every secret of its root config.
  secrets:
    - VEYRA_ENROLLMENT_TOKEN
  managedSecret:
    name: veyra-enrollment
    namespace: veyra
    type: Opaque
  processors:
    VEYRA_ENROLLMENT_TOKEN: {type: plain, asName: token}
`

/** In braces, so that a shell without bracketed paste does not read the next line as the token. */
export const commands = `{
  kubectl create namespace veyra
  printf 'Token: '; read -rs TOKEN; echo
  printf %s "$TOKEN" | kubectl -n veyra create secret generic veyra-enrollment --from-file=token=/dev/stdin
  unset TOKEN
  helm upgrade --install veyra-agent deploy/helm/veyra-agent -n veyra -f values.yaml
}
`
