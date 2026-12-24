terraform {
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
}

variable "region" {
  type    = string
  default = "ap-south-1"
}

provider "aws" {
  region = var.region
}

data "aws_caller_identity" "current" {}
data "aws_vpc" "default" { default = true }

locals {
  ec2 = "arn:aws:ec2:${var.region}:${data.aws_caller_identity.current.account_id}"
  tags = {
    ManagedBy = "offload"
    Project   = "offload"
  }
  create = {
    StringEquals = { "aws:RequestTag/ManagedBy" = "offload" }
    StringLike   = { "aws:RequestTag/OffloadJob" = "job-*" }
  }
  owned = {
    StringEquals = { "aws:ResourceTag/ManagedBy" = "offload" }
    StringLike   = { "aws:ResourceTag/OffloadJob" = "job-*" }
  }
}

resource "aws_iam_user" "cli" {
  name = "offload"
  tags = local.tags
}

resource "aws_iam_policy" "cli" {
  name = "offload-worker"
  tags = local.tags
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect   = "Allow"
        Action   = "ssm:GetParameter"
        Resource = "arn:aws:ssm:${var.region}::parameter/aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id"
      },
      {
        Effect = "Allow"
        Action = [
          "ec2:DescribeFleets", "ec2:DescribeFleetInstances", "ec2:DescribeInstances",
          "ec2:DescribeLaunchTemplates", "ec2:DescribeLaunchTemplateVersions",
          "ec2:DescribeNetworkInterfaces", "ec2:DescribeRouteTables", "ec2:DescribeSecurityGroups",
          "ec2:DescribeSecurityGroupRules", "ec2:DescribeSubnets", "ec2:DescribeVolumes",
          "ec2:DescribeVpcAttribute", "ec2:DescribeVpcs"
        ]
        Resource  = "*"
        Condition = { StringEquals = { "aws:RequestedRegion" = var.region } }
      },
      {
        Effect    = "Allow"
        Action    = ["ec2:CreateFleet", "ec2:CreateLaunchTemplate", "ec2:CreateSecurityGroup"]
        Resource  = [for type in ["fleet", "launch-template", "security-group"] : "${local.ec2}:${type}/*"]
        Condition = local.create
      },
      {
        Effect   = "Allow"
        Action   = "ec2:CreateSecurityGroup"
        Resource = data.aws_vpc.default.arn
      },
      {
        Effect    = "Allow"
        Action    = ["ec2:CreateFleet", "ec2:RunInstances"]
        Resource  = ["${local.ec2}:launch-template/*", "${local.ec2}:security-group/*"]
        Condition = local.owned
      },
      {
        Effect   = "Allow"
        Action   = ["ec2:RunInstances", "ec2:CreateFleet"]
        Resource = ["arn:aws:ec2:${var.region}::image/*", "${local.ec2}:subnet/*", "${local.ec2}:network-interface/*"]
      },
      {
        Effect   = "Allow"
        Action   = ["ec2:RunInstances", "ec2:CreateFleet"]
        Resource = "${local.ec2}:instance/*"
        Condition = {
          # Fleet validates RunInstances before applying market selection or worker tags.
          StringEquals = {
            "ec2:InstanceType"       = ["m6a.xlarge", "m6a.2xlarge", "m6a.4xlarge", "m6a.8xlarge"]
            "ec2:MetadataHttpTokens" = "required"
          }
          ArnLike = { "ec2:LaunchTemplate" = "${local.ec2}:launch-template/*" }
        }
      },
      {
        Effect   = "Allow"
        Action   = ["ec2:RunInstances", "ec2:CreateFleet"]
        Resource = "${local.ec2}:volume/*"
        Condition = {
          StringEqualsIfExists          = { "ec2:VolumeType" = "gp3" }
          NumericLessThanEqualsIfExists = { "ec2:VolumeSize" = 50 }
          BoolIfExists                  = { "ec2:Encrypted" = "true" }
        }
      },
      {
        Effect   = "Allow"
        Action   = "ec2:CreateTags"
        Resource = "${local.ec2}:*"
        Condition = {
          StringEquals = {
            "ec2:CreateAction" = ["CreateFleet", "CreateLaunchTemplate", "CreateSecurityGroup", "RunInstances"]
          }
        }
      },
      {
        Effect = "Allow"
        Action = [
          "ec2:AuthorizeSecurityGroupIngress", "ec2:AuthorizeSecurityGroupEgress",
          "ec2:RevokeSecurityGroupIngress", "ec2:RevokeSecurityGroupEgress",
          "ec2:DeleteSecurityGroup", "ec2:DeleteLaunchTemplate", "ec2:DeleteFleets",
          "ec2:GetConsoleOutput"
        ]
        Resource  = "${local.ec2}:*"
        Condition = local.owned
      }
    ]
  })
}

resource "aws_iam_user_policy_attachment" "cli" {
  user       = aws_iam_user.cli.name
  policy_arn = aws_iam_policy.cli.arn
}

# Run this root outside the checkout. Supply a binary OpenPGP public key.
resource "aws_iam_access_key" "cli" {
  user       = aws_iam_user.cli.name
  pgp_key    = filebase64("public.gpg")
  depends_on = [aws_iam_user_policy_attachment.cli]
}
