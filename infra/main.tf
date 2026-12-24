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
variable "project" { type = string }
variable "instance_type" { type = string }
variable "job" { type = string }
variable "source_ip" { type = string }
variable "public_key" { type = string }
variable "deadline" { type = string }

locals {
  tags = {
    Project    = var.project
    ManagedBy  = "offload"
    OffloadJob = var.job
    ExpiresAt  = var.deadline
  }
}

data "aws_ssm_parameter" "ubuntu" {
  name = "/aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id"
}
data "aws_vpc" "default" { default = true }
data "aws_subnets" "default" {
  filter {
    name   = "vpc-id"
    values = [data.aws_vpc.default.id]
  }
  filter {
    name   = "default-for-az"
    values = ["true"]
  }
}
resource "aws_security_group" "worker" {
  name_prefix = "offload-"
  vpc_id      = data.aws_vpc.default.id
  ingress {
    from_port   = 22
    to_port     = 22
    protocol    = "tcp"
    cidr_blocks = ["${var.source_ip}/32"]
  }
  egress {
    from_port   = 0
    to_port     = 0
    protocol    = "-1"
    cidr_blocks = ["0.0.0.0/0"]
  }
  tags = local.tags
}
resource "aws_launch_template" "worker" {
  name_prefix   = "offload-"
  image_id      = nonsensitive(data.aws_ssm_parameter.ubuntu.value)
  instance_type = var.instance_type
  network_interfaces {
    associate_public_ip_address = true
    delete_on_termination       = true
    security_groups             = [aws_security_group.worker.id]
  }
  metadata_options {
    http_tokens                 = "required"
    http_put_response_hop_limit = 1
  }
  block_device_mappings {
    device_name = "/dev/sda1"
    ebs {
      delete_on_termination = true
      encrypted             = true
      volume_size           = 50
      volume_type           = "gp3"
    }
  }
  user_data = base64encode(<<-BOOT
    #!/bin/bash
    set -eu
    systemd-run --on-active=5min --unit=offload-idle /usr/sbin/poweroff
    install -d -m 700 -o ubuntu -g ubuntu /home/ubuntu/.ssh
    echo 'restrict ${var.public_key}' > /home/ubuntu/.ssh/authorized_keys
    chown ubuntu:ubuntu /home/ubuntu/.ssh/authorized_keys
    chmod 600 /home/ubuntu/.ssh/authorized_keys
    echo "OFFLOAD_HOST $(cut -d ' ' -f2 /etc/ssh/ssh_host_ed25519_key.pub)" >/dev/console
  BOOT
  )
  tags = local.tags
  dynamic "tag_specifications" {
    for_each = toset(["instance", "volume"])
    content {
      resource_type = tag_specifications.value
      tags          = local.tags
    }
  }
}
resource "aws_ec2_fleet" "worker" {
  type                                = "request"
  valid_until                         = var.deadline
  terminate_instances                 = true
  terminate_instances_with_expiration = true
  tags                                = local.tags
  target_capacity_specification {
    default_target_capacity_type = "spot"
    total_target_capacity        = 1
    on_demand_target_capacity    = 0
  }
  spot_options {
    allocation_strategy            = "price-capacity-optimized"
    instance_interruption_behavior = "terminate"
  }
  launch_template_config {
    launch_template_specification {
      launch_template_id = aws_launch_template.worker.id
      version            = tostring(aws_launch_template.worker.latest_version)
    }
    dynamic "override" {
      for_each = toset(data.aws_subnets.default.ids)
      content {
        subnet_id     = override.value
        instance_type = var.instance_type
      }
    }
  }
}
