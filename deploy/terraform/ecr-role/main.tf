# The role Veyra's worker assumes to read image metadata. It cannot push, and has no hold on EKS.
# For the team's own Terraform repository; Veyra never runs this.
variable "trusted_principal_arn" {
  description = "IAM role the Veyra worker runs as"
  type        = string
}
variable "external_id" {
  description = "External ID shown when the registry connection is created in Veyra"
  type        = string
}
variable "repository_arns" {
  description = "ECR repositories previews may use"
  type        = list(string)
}
variable "name" {
  type    = string
  default = "veyra-ecr-read"
}

data "aws_iam_policy_document" "trust" {
  statement {
    actions = ["sts:AssumeRole"]
    principals {
      type        = "AWS"
      identifiers = [var.trusted_principal_arn]
    }
    condition {
      test     = "StringEquals"
      variable = "sts:ExternalId"
      values   = [var.external_id]
    }
  }
}

data "aws_iam_policy_document" "read" {
  statement {
    actions   = ["ecr:DescribeImages"]
    resources = var.repository_arns
  }
}

resource "aws_iam_role" "this" {
  name                 = var.name
  assume_role_policy   = data.aws_iam_policy_document.trust.json
  max_session_duration = 3600
}

resource "aws_iam_role_policy" "read" {
  name   = "ecr-read"
  role   = aws_iam_role.this.id
  policy = data.aws_iam_policy_document.read.json
}

output "role_arn" {
  value = aws_iam_role.this.arn
}
