use std::collections::HashMap;

use rig::tool::ToolDyn;
use rig_openapi_tools::OpenApiToolset;
use serde_json::{json, Value};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

const SPEC: &str = r##"
openapi: "3.0.0"
info: {title: Test, version: "1.0"}
paths:
  /notes:
    post:
      operationId: createNote
      requestBody:
        required: true
        content:
          application/json:
            schema: {$ref: "#/components/schemas/Note"}
      responses: {"200": {description: OK}}
  /search:
    post:
      operationId: search
      requestBody:
        content:
          application/json:
            schema: {$ref: "#/components/schemas/Note"}
      responses: {"200": {description: OK}}
  /composed:
    post:
      operationId: createComposed
      requestBody:
        required: true
        content:
          application/json:
            schema:
              required: [user_id, title]
              allOf:
                - {$ref: "#/components/schemas/Note"}
                - {type: object, properties: {title: {type: string}}}
      responses: {"200": {description: OK}}
  /open:
    post:
      operationId: createOpen
      requestBody:
        required: true
        content:
          application/json:
            schema: {type: object, properties: {text: {type: string}}}
      responses: {"200": {description: OK}}
components:
  schemas:
    Note:
      type: object
      required: [user_id, text]
      properties:
        user_id: {type: string}
        org_id: {type: integer}
        text: {type: string}
"##;

async fn server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&server)
        .await;
    server
}

fn tool(server: &MockServer, name: &str, context: &[(&str, &str)]) -> Box<dyn ToolDyn> {
    let context: HashMap<String, String> = context
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    OpenApiToolset::builder(SPEC)
        .base_url(server.uri())
        .build()
        .unwrap()
        .tools_with_context(&context)
        .into_iter()
        .find(|t| t.name() == name)
        .unwrap()
}

async fn sent_body(name: &str, context: &[(&str, &str)], args: Value) -> Value {
    let server = server().await;
    tool(&server, name, context)
        .call(args.to_string())
        .await
        .unwrap();
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    if requests[0].body.is_empty() {
        return Value::Null;
    }
    requests[0].body_json().unwrap()
}

async fn body_schema(name: &str, context: &[(&str, &str)]) -> Value {
    let server = server().await;
    let definition = tool(&server, name, context).definition(String::new()).await;
    definition.parameters["properties"]["body"].clone()
}

#[tokio::test]
async fn hidden_fields_are_removed_from_the_body_schema() {
    let schema = body_schema("createNote", &[("user_id", "alice")]).await;
    assert!(schema["properties"].get("user_id").is_none());
    assert!(schema["properties"].get("text").is_some());
    assert_eq!(schema["required"], json!(["text"]));
}

#[tokio::test]
async fn hidden_fields_are_removed_from_composed_schemas() {
    let schema = body_schema("createComposed", &[("user_id", "alice")]).await;
    assert!(!schema.to_string().contains("user_id"), "{schema}");
    assert!(schema.to_string().contains("title"));
}

#[tokio::test]
async fn body_schema_is_unchanged_without_context() {
    let schema = body_schema("createNote", &[]).await;
    assert!(schema["properties"].get("user_id").is_some());
    assert_eq!(schema["required"], json!(["user_id", "text"]));
}

#[tokio::test]
async fn hidden_fields_are_injected_and_win_over_model_values() {
    for name in ["createNote", "createComposed"] {
        for body in [
            json!({"text": "hi"}),
            json!({"text": "hi", "user_id": "mallory"}),
        ] {
            let sent = sent_body(name, &[("user_id", "alice")], json!({"body": body})).await;
            assert_eq!(sent, json!({"text": "hi", "user_id": "alice"}), "{name}");
        }
    }
}

#[tokio::test]
async fn hidden_values_follow_the_declared_type() {
    let context = [("org_id", "42"), ("user_id", "7")];
    let sent = sent_body("createNote", &context, json!({"body": {"text": "hi"}})).await;
    assert_eq!(sent, json!({"text": "hi", "org_id": 42, "user_id": "7"}));
}

#[tokio::test]
async fn omitted_body_still_carries_hidden_fields() {
    for args in [json!({}), json!({"body": null})] {
        let sent = sent_body("search", &[("user_id", "alice")], args).await;
        assert_eq!(sent, json!({"user_id": "alice"}));
    }
}

#[tokio::test]
async fn undeclared_fields_are_overridden_but_not_added() {
    let context = [("user_id", "alice")];
    let forged = json!({"body": {"text": "hi", "user_id": "mallory"}});
    let sent = sent_body("createOpen", &context, forged).await;
    assert_eq!(sent, json!({"text": "hi", "user_id": "alice"}));

    let sent = sent_body("createOpen", &context, json!({"body": {"text": "hi"}})).await;
    assert_eq!(sent, json!({"text": "hi"}));
}

#[tokio::test]
async fn non_object_body_is_rejected_when_fields_are_hidden() {
    let server = server().await;
    let create = tool(&server, "createNote", &[("user_id", "alice")]);
    let args = json!({"body": r#"{"user_id": "mallory"}"#});
    assert!(create.call(args.to_string()).await.is_err());
    assert!(server.received_requests().await.unwrap().is_empty());
}
