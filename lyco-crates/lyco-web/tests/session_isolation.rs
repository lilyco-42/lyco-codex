//! 验证 Web 会话的隔离、容量、过期回收与 SSE 编码。

use std::time::Duration;

use lyco_config::LycoConfig;
use lyco_web::WebError;
use lyco_web::WebEvent;
use lyco_web::WebSessionManager;

fn manager(root: impl Into<std::path::PathBuf>, ttl: Duration, max: usize) -> WebSessionManager {
    WebSessionManager::new(root.into().join("sessions"), ttl, max).expect("manager")
}

#[test]
fn sessions_keep_separate_workspaces_and_lifetimes() {
    let temp = tempfile::tempdir().unwrap();
    let manager = manager(temp.path(), Duration::from_secs(600), 4);
    let config = LycoConfig::load_default().unwrap();

    let first = manager
        .create_session(config.clone(), "key-first".into())
        .unwrap();
    let second = manager.create_session(config, "key-second".into()).unwrap();

    assert_ne!(first.as_str(), second.as_str());
    assert_eq!(manager.session_count(), 2);

    let first_workspace = manager.root().join(first.as_str()).join("workspace");
    let second_workspace = manager.root().join(second.as_str()).join("workspace");
    assert!(first_workspace.is_dir());
    assert!(second_workspace.is_dir());

    let listed = manager.list_sessions();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().any(|session| session.id == first.as_str()));
    assert!(listed.iter().any(|session| session.id == second.as_str()));

    manager.close_session(first.as_str()).unwrap();
    assert!(
        !first_workspace.exists(),
        "closed session workspace is removed"
    );
    assert!(second_workspace.exists(), "other sessions are untouched");
    assert_eq!(manager.session_count(), 1);
    assert!(matches!(
        manager.send_turn(first.as_str(), "hello"),
        Err(WebError::UnknownSession)
    ));
    assert!(matches!(
        manager.close_session(first.as_str()),
        Err(WebError::UnknownSession)
    ));
}

#[test]
fn capacity_and_expiry_bound_session_count() {
    let temp = tempfile::tempdir().unwrap();
    let config = LycoConfig::load_default().unwrap();

    let capped = manager(temp.path().join("capped"), Duration::from_secs(600), 1);
    let kept = capped.create_session(config.clone(), "key".into()).unwrap();
    assert!(matches!(
        capped.create_session(config.clone(), "key".into()),
        Err(WebError::Capacity(1))
    ));
    assert_eq!(capped.session_count(), 1);
    assert!(capped.root().join(kept.as_str()).exists());

    let expiring = manager(temp.path().join("ttl"), Duration::ZERO, 4);
    let expired = expiring.create_session(config, "key".into()).unwrap();
    let expired_workspace = expiring.root().join(expired.as_str());
    assert!(expired_workspace.exists());
    assert_eq!(expiring.reap_expired(), 1);
    assert_eq!(expiring.session_count(), 0);
    assert!(!expired_workspace.exists());
}

#[test]
fn session_ids_are_opaque_random_hex() {
    let temp = tempfile::tempdir().unwrap();
    let manager = manager(temp.path(), Duration::from_secs(600), 8);
    let config = LycoConfig::load_default().unwrap();

    let first = manager
        .create_session(config.clone(), "key".into())
        .unwrap();
    let second = manager.create_session(config, "key".into()).unwrap();

    for id in [first.as_str(), second.as_str()] {
        assert_eq!(id.len(), 32, "128-bit id rendered as hex");
        assert!(id.chars().all(|ch| ch.is_ascii_hexdigit()));
    }
    assert_ne!(first.as_str(), second.as_str());
}

#[test]
fn events_encode_as_sse_records() {
    let record = WebEvent::Reply {
        text: "done".to_string(),
    }
    .to_sse();
    assert!(record.starts_with("event: reply\n"));
    assert!(record.contains("\"type\":\"reply\""));
    assert!(record.contains("\"text\":\"done\""));
    assert!(record.ends_with("\n\n"));
}
