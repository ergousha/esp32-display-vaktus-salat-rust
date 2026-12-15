output "data_bucket" {
  description = "S3 bucket storing prayer-time caches, archives, and lazy location caches."
  value       = aws_s3_bucket.data.bucket
}

output "requests_queue_url" {
  description = "SQS Standard queue decoupling IoT Rules from vaktus-cloud Lambda."
  value       = aws_sqs_queue.requests.url
}

output "lambda_function_name" {
  description = "Name of the vaktus-cloud Lambda function."
  value       = aws_lambda_function.cloud.function_name
}

output "iot_rules" {
  description = "Basic Ingest IoT Topic Rule names."
  value = [
    aws_iot_topic_rule.prayers.name,
    aws_iot_topic_rule.location.name,
  ]
}
