//! Component conformance and conversion with broker-owned file descriptors.
use dekopon_broker_host::{BrokerHostError, HostCallRejection};
use dekopon_heic_provider::HeicProvider;
use dekopon_provider_sdk::{CommandRunOutcome, provider};
use dekopon_provider_sdk_testkit::{Harness, HarnessError, conformance};
use serde_json::json;
use std::{path::PathBuf, process::Command};

fn component() -> PathBuf {
    std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .expect("DEKOPON_PROVIDER_COMPONENT must name freshly built component")
        .into()
}
#[test]
fn real_component_conforms_to_assets_and_stdio_contract() {
    conformance::<HeicProvider>(component()).expect("asset + stdio and typed manifest");
}
#[test]
fn component_has_only_assets_stdio_and_provider_export() {
    let output = Command::new("wasm-tools")
        .args(["component", "wit"])
        .arg(component())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let wit = String::from_utf8(output.stdout).unwrap();
    let imports: Vec<_> = wit
        .lines()
        .filter(|line| line.trim_start().starts_with("import "))
        .collect();
    assert_eq!(imports.len(), 2, "{wit}");
    for name in ["dekopon:asset/asset@0.1.0", "dekopon:stdio/streams@0.1.0"] {
        assert!(imports.iter().any(|line| line.contains(name)), "{wit}");
    }
    for export in [
        "export describe: func() -> string",
        "export invoke: func(capability: string, input-json: string) -> result<_, u8>",
        "export run-command: func(argv: list<string>, stdin-piped: bool) -> string",
    ] {
        assert!(wit.contains(export), "missing {export}: {wit}");
    }
    for denied in [
        "wasi:",
        "dekopon:http/",
        "dekopon:clock/",
        "dekopon:settings/",
        "dekopon:storage/",
    ] {
        assert!(!wit.contains(denied), "unexpected import {denied}: {wit}");
    }
}
#[test]
fn missing_descriptor_is_refusal_not_successful_conversion() {
    let path = component();
    let CommandRunOutcome::Proposed {
        capability,
        input,
        secret_use,
    } = provider::command::<HeicProvider>(&["chat-asset:1".into()], false)
    else {
        panic!("proposal")
    };
    assert_eq!(capability.as_str(), "heic.convert");
    assert_eq!(input, json!({"source":"chat-asset:1"}));
    assert!(secret_use.is_none());
    let denied = Harness::<HeicProvider>::get(&path)
        .call("heic.convert", input)
        .expect_err("no descriptor supplied");
    let HarnessError::Invocation(failure) = denied else {
        panic!("expected invocation failure from broker host: {denied}");
    };
    assert!(
        matches!(
            failure.error.as_ref(),
            BrokerHostError::HostCallRejected {
                reason: HostCallRejection::AssetCallRejected,
                ..
            }
        ),
        "unexpected refusal: {failure:?}"
    );
    let bad = Harness::<HeicProvider>::get(&path)
        .call("heic.convert", json!({"source":"/etc/passwd"}))
        .expect("guest rejects invalid input");
    assert_ne!(bad.status, 0);
    assert!(bad.stdout.is_empty());
    let CommandRunOutcome::Failed { .. } =
        provider::command::<HeicProvider>(&["chat-asset:1".into()], true)
    else {
        panic!("stdin denied")
    };
}

#[tokio::test]
async fn wasmtime_converts_a_48_megapixel_tiled_main10_photo_with_the_pi_fuel_budget() {
    use dekopon_broker_host::{
        BrokerHostLimits, BrokerHostOptions, BrokerProviderRegistry, CompiledCacheMode,
        asset::AssetInputs,
    };
    use dekopon_broker_protocol::{AssetEncoding, AssetRow, Streams};
    use dekopon_capability::{
        AssetConstraints, ExecutionConstraints, ProposedInvocation, broker::AuthorizationGate,
    };
    use dekopon_core::{Actor, TraceId};
    use std::{fs::File, os::unix::net::UnixStream};

    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let fixture =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gradient-48mp.heic");
    let input = File::open(fixture).unwrap();
    let bytes = input.metadata().unwrap().len();
    let dir = tempfile::tempdir().unwrap();
    let limits = BrokerHostLimits {
        fuel: 24_000_000_000,
        max_timeout: std::time::Duration::from_secs(300),
        ..Default::default()
    };
    let mut options = BrokerHostOptions {
        cwasm_dir: Some(dir.path().join("cwasm")),
        compiled_cache_mode: CompiledCacheMode::Publisher,
        ..Default::default()
    };
    drop(
        BrokerProviderRegistry::load_with_options([component()], limits.clone(), None, &options)
            .await
            .unwrap(),
    );
    options.compiled_cache_mode = CompiledCacheMode::Reader;
    let mut registry =
        BrokerProviderRegistry::load_with_options([component()], limits, None, &options)
            .await
            .unwrap();
    registry.set_assets(dekopon_http_host::asset::AssetDirectory::new(
        dir.path().into(),
        64 * 1024 * 1024,
    ));
    let authorized = AuthorizationGate::new()
        .authorize(
            ProposedInvocation::new(
                "heic-fixture".parse().unwrap(),
                "heic.convert".parse().unwrap(),
                Actor::Agent {
                    agent: "fixture-agent".parse().unwrap(),
                },
                TraceId::new([1; 16]).unwrap(),
                json!({"source": "chat-asset:1", "format": "auto"}),
            ),
            "heic".parse().unwrap(),
            "fixture".into(),
            "fixture".parse().unwrap(),
            "a".repeat(64),
            ExecutionConstraints {
                timeout_ms: 60_000,
                asset: Some(AssetConstraints {
                    attach: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let (writer, _reader) = UnixStream::pair().unwrap();
    let started = std::time::Instant::now();
    let result = registry
        .invoke(
            authorized,
            None,
            AssetInputs {
                rows: vec![AssetRow {
                    id: 1,
                    content_type: "image/heic".into(),
                    encoding: AssetEncoding::Identity,
                    bytes: Some(bytes),
                    origin: "chat".into(),
                    sent: false,
                }],
                descriptors: vec![input.into()],
                streams: Some(Streams {
                    stdin: None,
                    stdout: writer.into(),
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result.assets.attached.len(), 1);
    assert_eq!(result.assets.attached[0].content_type, "image/jpeg");
    assert!(result.assets.attached[0].bytes < 8 * 1024 * 1024);
    eprintln!(
        "48 MP CWASM conversion took {:?}, output {} bytes",
        started.elapsed(),
        result.assets.attached[0].bytes
    );
}
