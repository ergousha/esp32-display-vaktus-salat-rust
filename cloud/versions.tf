terraform {
  required_version = ">= 1.10.0"

  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.71"
    }
    archive = {
      source  = "hashicorp/archive"
      version = "~> 2.7"
    }
  }

  backend "s3" {
    bucket       = "esp32-ztp-tfstate-637423178579"
    key          = "products/vaktus/cloud.tfstate"
    region       = "eu-central-1"
    encrypt      = true
    use_lockfile = true
  }
}

locals {
  product = "vaktus"
}

provider "aws" {
  region = "eu-central-1"

  default_tags {
    tags = {
      Product   = local.product
      ManagedBy = "terraform"
    }
  }
}
