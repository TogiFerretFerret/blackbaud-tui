use bromine::{Credentials, SavedSession};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::*;

async fn send(stream: &mut BufReader<tokio::io::DuplexStream>, message: Value) {
    stream.write_all(format!("{message}\n").as_bytes()).await.unwrap();
}

async fn receive(stream: &mut BufReader<tokio::io::DuplexStream>) -> Value {
    let mut line = String::new();
    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
    serde_json::from_str(&line).unwrap()
}

#[tokio::test]
async fn mcp_returns_raw_lean_tables_from_bromine() {
    let mut lms = mockito::Server::new_async().await;
    let expired = lms.mock("GET", "/api/webapp/context").match_header("cookie", "t=expired").with_status(401).create_async().await;
    let mint = lms.mock("POST", "/oauth2/token").with_body(r#"{"access_token":"test-bearer"}"#).create_async().await;
    let login = lms
        .mock("GET", "/api/bbid/login")
        .match_query("loginTypeId=1")
        .match_header("authorization", "Bearer test-bearer")
        .with_header("set-cookie", "t=test-token; Path=/")
        .with_body(r#"{"LoginSuccessful":true}"#)
        .create_async()
        .await;
    let fixture = lms
        .mock("GET", "/api/webapp/context")
        .match_header("cookie", "t=test-token")
        .with_body(
            json!({
                "UserInfo": {"UserId": 7},
                "Groups": [
                    {"GroupName": "Math", "SectionId": 10, "LeadSectionId": 11, "Category": "Math"},
                    {"GroupName": "Latin", "SectionId": 20, "LeadSectionId": 21, "Category": "Languages"}
                ]
            })
            .to_string(),
        )
        .create_async()
        .await;
    let assignments = lms
        .mock("GET", "/api/assignment/forsection/11/")
        .match_query(mockito::Matcher::Any)
        .with_body(
            json!([
                {"AssignmentIndexId": 101, "AssignmentDescription": "Read chapter 2", "MissingInd": true},
                {"AssignmentIndexId": 102, "AssignmentDescription": "Do problem 1", "AssignmentStatus": 1}
            ])
            .to_string(),
        )
        .create_async()
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::new(false);
    server.endpoints.lms = lms.url();
    server.endpoints.sts_sso = lms.url();
    server.store = SessionStore::at(dir.path().join("session.json"));
    server
        .store
        .save(&SavedSession {
            username: "test".into(),
            tt: "expired".into(),
            credentials: Credentials { auth_svc_token: "test-auth".into(), user_data_session_id: "test-session".into() },
        })
        .unwrap();

    let (transport, peer) = tokio::io::duplex(32 * 1024);
    let mut peer = BufReader::new(peer);
    let store = server.store.clone();
    let service = tokio::spawn(async move { server.serve(transport).await.unwrap().waiting().await.unwrap() });

    send(
        &mut peer,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name":"test", "version":"1"}}
        }),
    )
    .await;
    let init = receive(&mut peer).await;
    assert!(init["result"]["capabilities"]["tools"].is_object(), "{init}");
    send(&mut peer, json!({"jsonrpc":"2.0", "method":"notifications/initialized"})).await;

    send(&mut peer, json!({"jsonrpc":"2.0", "id":2, "method":"tools/list"})).await;
    let list = receive(&mut peer).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "classes"));
    assert!(tools.iter().any(|tool| tool["name"] == "sign_in"));
    assert!(!tools.iter().any(|tool| tool["name"] == "create_task"));

    send(
        &mut peer,
        json!({
            "jsonrpc":"2.0", "id":3, "method":"tools/call", "params":{"name":"classes","arguments":{}}
        }),
    )
    .await;
    let response = receive(&mut peer).await;
    let result = &response["result"];
    assert_eq!(
        result["content"],
        json!([{"type":"text","text":"[2]:name\tsection_id\tlead_section_id\tteacher\tsubject\n  Math\t10\t11\t_\tMath\n  Latin\t20\t21\t_\tLanguages"}]),
        "{response}"
    );
    assert!(result.get("structuredContent").is_none());
    expired.assert_async().await;
    mint.assert_async().await;
    login.assert_async().await;
    fixture.assert_async().await;
    assert_eq!(store.load().unwrap().unwrap().tt, "test-token");

    send(
        &mut peer,
        json!({
            "jsonrpc":"2.0", "id":4, "method":"tools/call",
            "params":{"name":"class_assignments","arguments":{"lead_section_id":11}}
        }),
    )
    .await;
    let response = receive(&mut peer).await;
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("[2]:id\tname\t"), "{response}");
    let rows: Value = lean_rs::from_str(text).unwrap();
    assert_eq!(rows[0]["missing"], true);
    assert_eq!(rows[1]["status"], "completed");
    assignments.assert_async().await;
    drop(peer);
    service.await.unwrap();
}
