//! TDD guard: a switch terminal shows one pane, so switch servers reject requests that add one.

use super::*;

const SWITCH_SINGLE_PANE_CODE: &str = "switch_single_pane";

fn switch_server() -> HeadlessServer {
    let mut server = test_headless_server();
    server.ephemeral = Some(EphemeralLifecycle::default());
    server
}

fn send(server: &mut HeadlessServer, method: &str, params: serde_json::Value) -> serde_json::Value {
    let request: api::schema::Request = serde_json::from_value(serde_json::json!({
        "id": method,
        "method": method,
        "params": params,
    }))
    .expect("valid test request");
    let (respond_to, response_rx) = std::sync::mpsc::channel();
    server.handle_api_request_with_shutdown_check(api::ApiRequestMessage {
        request,
        respond_to,
        response_write_complete: None,
    });
    let response = response_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("api response");
    serde_json::from_str(&response).expect("json response")
}

fn error_code(response: &serde_json::Value) -> Option<&str> {
    response["error"]["code"].as_str()
}

fn pane_count(server: &HeadlessServer) -> usize {
    server
        .app
        .state
        .workspaces
        .iter()
        .flat_map(|ws| ws.tabs.iter())
        .map(|tab| tab.panes.len())
        .sum()
}

#[test]
fn switch_server_rejects_requests_that_add_a_pane_to_a_terminal() {
    let mut server = switch_server();
    let requests = [
        ("pane.split", serde_json::json!({ "direction": "right" })),
        ("tab.create", serde_json::json!({})),
        ("workspace.create", serde_json::json!({})),
        (
            "layout.apply",
            serde_json::json!({ "root": { "type": "pane" } }),
        ),
        (
            "plugin.pane.open",
            serde_json::json!({ "plugin_id": "demo", "entrypoint": "main" }),
        ),
        ("worktree.create", serde_json::json!({})),
        ("worktree.open", serde_json::json!({})),
        (
            "pane.move",
            serde_json::json!({
                "pane_id": "w1:p1",
                "destination": { "type": "tab", "tab_id": "w1:t2", "split": "right" },
            }),
        ),
    ];

    for (method, params) in requests {
        let response = send(&mut server, method, params);
        assert_eq!(
            error_code(&response),
            Some(SWITCH_SINGLE_PANE_CODE),
            "{method}: {response}"
        );
    }
    assert_eq!(pane_count(&server), 0);
    shutdown_test_runtimes(&mut server);
}

#[test]
fn switch_server_still_moves_a_pane_into_its_own_new_tab() {
    let mut server = switch_server();

    let response = send(
        &mut server,
        "pane.move",
        serde_json::json!({ "pane_id": "w1:p1", "destination": { "type": "new_tab" } }),
    );

    assert_ne!(
        error_code(&response),
        Some(SWITCH_SINGLE_PANE_CODE),
        "{response}"
    );
    shutdown_test_runtimes(&mut server);
}

#[test]
fn switch_server_rejects_pane_and_popup_commands_but_runs_shell_commands() {
    let mut server = switch_server();
    let config: crate::config::Config = toml::from_str(
        r#"
[[keys.command]]
key = "prefix+g"
command = "true"
type = "shell"

[[keys.command]]
key = "prefix+h"
command = "true"
type = "pane"

[[keys.command]]
key = "prefix+j"
command = "true"
type = "popup"
"#,
    )
    .expect("valid test config");
    let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
    server.app = crate::app::App::new(
        &config,
        crate::app::AppPolicy::TEST,
        None,
        api_rx,
        api::EventHub::default(),
    );
    let manifest = server.app.client_shell_command_manifest();
    let command_id = |action| {
        manifest
            .iter()
            .find(|command| command.action == action)
            .map(|command| command.command_id.clone())
            .expect("command in manifest")
    };

    for action in [
        crate::protocol::ClientShellCommandAction::Pane,
        crate::protocol::ClientShellCommandAction::Popup,
    ] {
        let response = send(
            &mut server,
            "command.invoke",
            serde_json::json!({ "command_id": command_id(action) }),
        );
        assert_eq!(
            error_code(&response),
            Some(SWITCH_SINGLE_PANE_CODE),
            "{action:?}: {response}"
        );
    }
    let response = send(
        &mut server,
        "command.invoke",
        serde_json::json!({
            "command_id": command_id(crate::protocol::ClientShellCommandAction::Shell),
        }),
    );
    assert_ne!(
        error_code(&response),
        Some(SWITCH_SINGLE_PANE_CODE),
        "{response}"
    );
    shutdown_test_runtimes(&mut server);
}

#[tokio::test]
async fn regular_server_still_creates_workspaces() {
    let mut server = test_headless_server();

    let response = send(&mut server, "workspace.create", serde_json::json!({}));

    assert!(response.get("error").is_none(), "{response}");
    assert_eq!(pane_count(&server), 1);
    shutdown_test_runtimes(&mut server);
}

#[cfg(unix)]
#[tokio::test]
async fn switch_terminal_keeps_one_pane_after_a_rejected_split() {
    let mut server = switch_server();
    let _control_rx = connect_pending_terminal_client_with_control_rx(&mut server, 7);
    assert!(
        server.handle_server_event(ServerEvent::ClientSpawnPassthrough {
            client_id: 7,
            spawn: crate::protocol::passthrough::PassthroughSpawnRequest {
                argv: vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()],
                cwd: std::env::temp_dir().display().to_string(),
                env: vec![("PATH".into(), "/usr/bin:/bin".into())],
                agent_name: None,
                program_name: None,
            },
        })
    );
    assert_eq!(pane_count(&server), 1);
    let pane_id = server
        .app
        .public_pane_id(0, server.app.state.workspaces[0].tabs[0].root_pane);

    let response = send(
        &mut server,
        "pane.split",
        serde_json::json!({ "target_pane_id": pane_id, "direction": "right" }),
    );

    assert_eq!(
        error_code(&response),
        Some(SWITCH_SINGLE_PANE_CODE),
        "{response}"
    );
    assert_eq!(pane_count(&server), 1);
    shutdown_test_runtimes(&mut server);
}
