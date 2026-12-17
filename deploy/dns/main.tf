terraform {
  required_version = ">= 1.10, < 2.0"
  required_providers {
    cloudflare = {
      source  = "registry.terraform.io/cloudflare/cloudflare"
      version = "= 5.30.0"
    }
  }
}

# The provider reads CLOUDFLARE_API_TOKEN from its own environment.
provider "cloudflare" {}

variable "zone_id" {
  description = "Cloudflare zone ID for wilk.dev"
  type        = string
  nullable    = false
  validation {
    condition     = can(regex("^[0-9a-f]{32}$", var.zone_id))
    error_message = "Supply the wilk.dev zone ID."
  }
}

locals {
  addresses = {
    relay1 = { A = "135.148.45.185", AAAA = "2604:2dc0:101:200::40f4" }
    relay2 = { A = "40.160.156.153", AAAA = "2604:2dc0:202:300::3bdd" }
  }
}

resource "cloudflare_dns_record" "relay" {
  for_each = merge([
    for host, addresses in local.addresses : {
      for type, address in addresses : "${host}-${type}" => {
        name    = "${host}.wilk.dev"
        type    = type
        address = address
      }
    }
  ]...)

  zone_id = var.zone_id
  name    = each.value.name
  type    = each.value.type
  content = each.value.address
  ttl     = 300
  proxied = false

  lifecycle {
    prevent_destroy = true
  }
}
