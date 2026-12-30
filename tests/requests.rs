use std::collections::HashMap;

use rig::tool::ToolDyn;
use rig_openapi_tools::{OpenApiToolset, OpenApiToolsetBuilder};
use serde_json::{json, Value};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const SPEC: &str = r#"
openapi: "3.0.0"
info: {title: Test, version: "1.0"}
paths:
  /items/{id}:
    get:
      operationId: getItem
      parameters:
        - {name: id, in: path, required: true, schema: {type: string}}
        - {name: user_id, in: query, schema: {type: string}}
        - {name: X-Api-Key, in: header, schema: {type: string}}
      responses: {"200": {description: OK}}
  /users/{id}:
    parameters:
      - {name: id, in: path, required: true, schema: {type: string}}
      - {name: verbose, in: query, description: shared, schema: {type: string}}
    get:
      operationId: getUser
      parameters:
        - {name: verbose, in: query, description: own, schema: {type: boolean}}
      responses: {"200": {description: OK}}
"#;

async fn server_with(response: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(response)
        .mount(&server)
        .await;
    server
}

async fn ok_server() -> MockServer {
    server_with(ResponseTemplate::new(200).set_body_json(json!({}))).await
}

fn builder(server: &MockServer) -> OpenApiToolsetBuilder {
    OpenApiToolset::builder(SPEC).base_url(server.uri())
}

fn tool(toolset: OpenApiToolset, name: &str) -> Box<dyn ToolDyn> {
    toolset
        .into_tools()
        .into_iter()
        .find(|t| t.name() == name)
        .unwrap()
}

async fn call(builder: OpenApiToolsetBuilder, name: &str, args: Value) -> Result<String, String> {
    tool(builder.build().unwrap(), name)
        .call(args.to_string())
        .await
        .map_err(|e| e.to_string())
}

async fn only_request(server: &MockServer) -> Request {
    let mut requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    requests.remove(0)
}

#[tokio::test]
async fn hidden_context_wins_over_model_arguments() {
    let server = ok_server().await;
    let toolset = builder(&server).build().unwrap();
    let context = HashMap::from([("user_id".to_string(), "alice".to_string())]);
    let tools = toolset.tools_with_context(&context);
    let get_item = tools.iter().find(|t| t.name() == "getItem").unwrap();

    get_item
        .call(json!({"id": "1", "user_id": "mallory"}).to_string())
        .await
        .unwrap();

    assert_eq!(
        only_request(&server).await.url.query(),
        Some("user_id=alice")
    );
}

#[tokio::test]
async fn path_values_are_encoded_as_one_segment() {
    let server = ok_server().await;
    call(
        builder(&server),
        "getItem",
        json!({"id": "../a b?x=1#é%2e"}),
    )
    .await
    .unwrap();

    let url = only_request(&server).await.url;
    assert_eq!(url.path(), "/items/..%2Fa%20b%3Fx%3D1%23%C3%A9%252e");
    assert_eq!(url.query(), None);
}

#[tokio::test]
async fn unusable_path_values_are_rejected_before_sending() {
    let server = ok_server().await;
    for args in [
        json!({"id": ".."}),
        json!({"id": "."}),
        json!({"id": ""}),
        json!({"id": null}),
        json!({}),
    ] {
        let result = call(builder(&server), "getItem", args.clone()).await;
        assert!(result.is_err(), "accepted {args}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn custom_client_keeps_configured_headers() {
    let server = ok_server().await;
    let configured = builder(&server)
        .client(reqwest::Client::new())
        .bearer_token("token")
        .api_key_header("X-Other", "other");
    call(configured, "getItem", json!({"id": "1"}))
        .await
        .unwrap();

    let headers = only_request(&server).await.headers;
    assert_eq!(headers["authorization"], "Bearer token");
    assert_eq!(headers["x-other"], "other");
}

#[tokio::test]
async fn configured_header_wins_over_model_arguments() {
    let server = ok_server().await;
    call(
        builder(&server).api_key_header("x-api-key", "real"),
        "getItem",
        json!({"id": "1", "X-Api-Key": "forged"}),
    )
    .await
    .unwrap();

    let headers = only_request(&server).await.headers;
    let values: Vec<_> = headers.get_all("x-api-key").iter().collect();
    assert_eq!(values, ["real"]);
}

#[tokio::test]
async fn basic_auth_wins_over_bearer_token() {
    let server = ok_server().await;
    call(
        builder(&server).bearer_token("token").basic_auth("u", "p"),
        "getItem",
        json!({"id": "1"}),
    )
    .await
    .unwrap();

    let headers = only_request(&server).await.headers;
    let values: Vec<_> = headers.get_all("authorization").iter().collect();
    assert_eq!(values, ["Basic dTpw"]);
}

#[tokio::test]
async fn path_level_parameters_are_inherited_and_overridable() {
    let server = ok_server().await;
    let get_user = tool(builder(&server).build().unwrap(), "getUser");

    let schema = get_user.definition(String::new()).await.parameters;
    assert_eq!(schema["required"], json!(["id"]));
    assert_eq!(schema["properties"]["verbose"]["type"], "boolean");
    assert_eq!(schema["properties"]["verbose"]["description"], "own");

    get_user
        .call(json!({"id": "7", "verbose": true}).to_string())
        .await
        .unwrap();
    let url = only_request(&server).await.url;
    assert_eq!(url.path(), "/users/7");
    assert_eq!(url.query(), Some("verbose=true"));
}

#[tokio::test]
async fn empty_success_response_reports_the_status() {
    let server = server_with(ResponseTemplate::new(204)).await;
    let result = call(builder(&server), "getItem", json!({"id": "1"})).await;
    assert_eq!(result.unwrap(), r#"{"status":204}"#);
}

#[tokio::test]
async fn non_json_success_response_is_returned_as_text() {
    let server = server_with(ResponseTemplate::new(200).set_body_string("plain text")).await;
    let result = call(builder(&server), "getItem", json!({"id": "1"})).await;
    assert_eq!(result.unwrap(), r#""plain text""#);
}

#[tokio::test]
async fn error_response_includes_status_and_body() {
    let body = json!({"error": "name is required"});
    let server = server_with(ResponseTemplate::new(422).set_body_json(body)).await;
    let error = call(builder(&server), "getItem", json!({"id": "1"}))
        .await
        .unwrap_err();
    assert!(error.contains("422"), "{error}");
    assert!(error.contains("name is required"), "{error}");
}

#[tokio::test]
async fn long_error_bodies_are_truncated() {
    let server = server_with(ResponseTemplate::new(500).set_body_string("é".repeat(50_000))).await;
    let error = call(builder(&server), "getItem", json!({"id": "1"}))
        .await
        .unwrap_err();
    assert!(error.chars().count() < 3_000);
    assert!(error.contains("truncated"));
}

#[tokio::test]
async fn errors_do_not_reveal_query_credentials() {
    let server = server_with(ResponseTemplate::new(500)).await;
    let unreachable = "http://127.0.0.1:1".to_string();
    for base_url in [server.uri(), unreachable] {
        let configured = OpenApiToolset::builder(SPEC)
            .base_url(base_url)
            .api_key_query("key", "s3cret");
        let error = call(configured, "getItem", json!({"id": "1"}))
            .await
            .unwrap_err();
        assert!(!error.contains("s3cret"), "{error}");
    }
}
