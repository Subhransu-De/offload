terraform {
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
}
provider "aws" {
  region = var.region
}
variable "region" {
  type    = string
  default = "ap-south-1"
}

resource "aws_iam_service_linked_role" "worker" {
  for_each         = toset(["spot.amazonaws.com", "ec2fleet.amazonaws.com"])
  aws_service_name = each.key
}
