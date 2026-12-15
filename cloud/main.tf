# Product cloud resources for Vaktu's-Salât (vaktus):
#   - Private S3 cache & archive bucket (vaktus-data-<account>)
#   - SQS Standard request queue (vaktus-requests) fed by Basic Ingest IoT rules
#   - Go Lambda (vaktus-cloud, ESM max_concurrency = 2) serving prayer packs
#     and lazy-cached location searches back over cmd/<thing>/{prayers,location}

data "aws_caller_identity" "current" {}
data "aws_region" "current" {}

data "aws_ssm_parameter" "platform" {
  name = "/iot-platform/products/${local.product}/platform"
}

locals {
  account_id = data.aws_caller_identity.current.account_id
  region     = data.aws_region.current.region
  platform   = jsondecode(data.aws_ssm_parameter.platform.value)
  iot_arn    = "arn:aws:iot:${local.region}:${local.account_id}"
}

# ---------------------------------------------------------------------------
# S3 cache & historical prayer archive
# ---------------------------------------------------------------------------
resource "aws_s3_bucket" "data" {
  bucket = "${local.product}-data-${local.account_id}"
}

resource "aws_s3_bucket_public_access_block" "data" {
  bucket                  = aws_s3_bucket.data.id
  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
}

resource "aws_s3_bucket_server_side_encryption_configuration" "data" {
  bucket = aws_s3_bucket.data.id

  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm = "AES256"
    }
  }
}

resource "aws_s3_bucket_lifecycle_configuration" "data" {
  bucket = aws_s3_bucket.data.id

  rule {
    id     = "abort-incomplete-multipart"
    status = "Enabled"

    filter {}

    abort_incomplete_multipart_upload {
      days_after_initiation = 1
    }
  }

  rule {
    id     = "expire-prayer-archives"
    status = "Enabled"

    filter {
      and {
        prefix = "prayers/"
        tags = {
          archive = "true"
        }
      }
    }

    expiration {
      days = 365
    }
  }
}

# ---------------------------------------------------------------------------
# CloudWatch Logs (1-3 days required by cloud.rego)
# ---------------------------------------------------------------------------
resource "aws_cloudwatch_log_group" "cloud" {
  name              = "/aws/lambda/${local.product}-cloud"
  retention_in_days = 3
}

# ---------------------------------------------------------------------------
# SQS Standard queue decoupling IoT Rules from Lambda (caps concurrency at 2)
# ---------------------------------------------------------------------------
resource "aws_sqs_queue" "requests" {
  name                       = "${local.product}-requests"
  visibility_timeout_seconds = 30
  message_retention_seconds  = 300
  receive_wait_time_seconds  = 20
  sqs_managed_sse_enabled    = true
}

# ---------------------------------------------------------------------------
# IAM role for IoT Rules -> SQS (confused-deputy protected)
# ---------------------------------------------------------------------------
data "aws_iam_policy_document" "rules_sqs_assume" {
  statement {
    actions = ["sts:AssumeRole"]
    principals {
      type        = "Service"
      identifiers = ["iot.amazonaws.com"]
    }
    condition {
      test     = "StringEquals"
      variable = "aws:SourceAccount"
      values   = [local.account_id]
    }
    condition {
      test     = "ArnEquals"
      variable = "aws:SourceArn"
      values = [
        "${local.iot_arn}:rule/${local.product}_prayers",
        "${local.iot_arn}:rule/${local.product}_location",
      ]
    }
  }
}

resource "aws_iam_role" "rules_sqs" {
  name               = "${local.product}-rules-sqs-role"
  assume_role_policy = data.aws_iam_policy_document.rules_sqs_assume.json
}

resource "aws_iam_role_policy" "rules_sqs" {
  name = "${local.product}-rules-sqs-policy"
  role = aws_iam_role.rules_sqs.id

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect   = "Allow"
      Action   = ["sqs:SendMessage"]
      Resource = aws_sqs_queue.requests.arn
    }]
  })
}

# ---------------------------------------------------------------------------
# IAM role for vaktus-cloud Lambda (least privilege)
# ---------------------------------------------------------------------------
data "aws_iam_policy_document" "cloud_assume" {
  statement {
    actions = ["sts:AssumeRole"]
    principals {
      type        = "Service"
      identifiers = ["lambda.amazonaws.com"]
    }
  }
}

resource "aws_iam_role" "cloud" {
  name               = "${local.product}-cloud-role"
  assume_role_policy = data.aws_iam_policy_document.cloud_assume.json
}

resource "aws_iam_role_policy" "cloud" {
  name = "${local.product}-cloud-policy"
  role = aws_iam_role.cloud.id

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect   = "Allow"
        Action   = ["logs:CreateLogStream", "logs:PutLogEvents"]
        Resource = "${aws_cloudwatch_log_group.cloud.arn}:*"
      },
      {
        Effect = "Allow"
        Action = [
          "sqs:ReceiveMessage",
          "sqs:DeleteMessage",
          "sqs:GetQueueAttributes",
        ]
        Resource = aws_sqs_queue.requests.arn
      },
      {
        Effect = "Allow"
        Action = [
          "s3:GetObject",
          "s3:PutObject",
          "s3:PutObjectTagging",
        ]
        Resource = "${aws_s3_bucket.data.arn}/*"
      },
      {
        Effect   = "Allow"
        Action   = ["iot:Publish", "iot:RetainPublish"]
        Resource = "${local.iot_arn}:topic/cmd/*/prayers"
      },
      {
        Effect   = "Allow"
        Action   = ["iot:Publish"]
        Resource = "${local.iot_arn}:topic/cmd/*/location"
      },
    ]
  })
}

# ---------------------------------------------------------------------------
# Go Lambda build & deployment (provided.al2023, 128 MB, timeout 10 s)
# ---------------------------------------------------------------------------
resource "terraform_data" "build_cloud" {
  triggers_replace = {
    source_hash = sha256(join("", [
      filesha256("${path.module}/go.mod"),
      filesha256("${path.module}/go.sum"),
      filesha256("${path.module}/lambda/vaktus_cloud/main.go"),
      filesha256("${path.module}/lambda/vaktus_cloud/emushaf.go"),
      filesha256("${path.module}/lambda/vaktus_cloud/cache.go"),
      filesha256("${path.module}/lambda/vaktus_cloud/search.go"),
    ]))
  }

  provisioner "local-exec" {
    working_dir = path.module
    command     = "GOOS=linux GOARCH=amd64 CGO_ENABLED=0 go build -ldflags='-s -w' -o lambda/vaktus_cloud/bootstrap ./lambda/vaktus_cloud"
  }
}

data "archive_file" "cloud_zip" {
  type        = "zip"
  source_file = "${path.module}/lambda/vaktus_cloud/bootstrap"
  output_path = "${path.module}/.build/vaktus_cloud.zip"
  depends_on  = [terraform_data.build_cloud]
}

resource "aws_lambda_function" "cloud" {
  function_name    = "${local.product}-cloud"
  role             = aws_iam_role.cloud.arn
  runtime          = "provided.al2023"
  handler          = "bootstrap"
  filename         = data.archive_file.cloud_zip.output_path
  source_code_hash = data.archive_file.cloud_zip.output_base64sha256

  memory_size = 128
  timeout     = 10

  environment {
    variables = {
      DATA_BUCKET      = aws_s3_bucket.data.bucket
      IOT_ENDPOINT     = local.platform.iot_endpoint
      EMUSHAF_BASE_URL = var.emushaf_base_url
    }
  }

  depends_on = [
    aws_cloudwatch_log_group.cloud,
    aws_iam_role_policy.cloud,
  ]
}

resource "aws_lambda_event_source_mapping" "requests" {
  event_source_arn = aws_sqs_queue.requests.arn
  function_name    = aws_lambda_function.cloud.arn
  batch_size       = 1

  scaling_config {
    maximum_concurrency = 2
  }

  depends_on = [aws_iam_role_policy.cloud]
}

# ---------------------------------------------------------------------------
# Basic Ingest IoT Topic Rules (killable = "true" for platform guard)
# ---------------------------------------------------------------------------
resource "aws_iot_topic_rule" "prayers" {
  name        = "${local.product}_prayers"
  description = "Basic Ingest prayer-time requests -> SQS -> vaktus-cloud Lambda."
  enabled     = true
  sql         = "SELECT 'prayers' AS kind, clientid() AS thing, district_id, have_until FROM 'vaktus/ingest/prayers'"
  sql_version = "2016-03-23"
  tags        = { killable = "true" }

  sqs {
    queue_url  = aws_sqs_queue.requests.url
    role_arn   = aws_iam_role.rules_sqs.arn
    use_base64 = false
  }
}

resource "aws_iot_topic_rule" "location" {
  name        = "${local.product}_location"
  description = "Basic Ingest location search requests -> SQS -> vaktus-cloud Lambda."
  enabled     = true
  sql         = "SELECT 'location' AS kind, clientid() AS thing, req, level, parent, q, limit FROM 'vaktus/ingest/location'"
  sql_version = "2016-03-23"
  tags        = { killable = "true" }

  sqs {
    queue_url  = aws_sqs_queue.requests.url
    role_arn   = aws_iam_role.rules_sqs.arn
    use_base64 = false
  }
}
