//! Component conformance and conversion with broker-owned file descriptors.
use dekopon_broker_host::{
    BrokerHostError, BrokerHostLimits, BrokerProviderRegistry, HostCallRejection,
    asset::AssetInputs,
};
use dekopon_broker_protocol::{AssetEncoding, AssetRow, DerivedAsset, Streams};
use dekopon_capability::{
    AssetConstraints, AuthorizedInvocation, ExecutionConstraints, ProposedInvocation,
    broker::AuthorizationGate,
};
use dekopon_core::{Actor, TraceId};
use dekopon_heic_provider::HeicProvider;
use dekopon_provider_sdk::{CommandRunOutcome, Reuse, provider};
use dekopon_provider_sdk_testkit::{Harness, HarnessError, conformance};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::Command,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn component() -> TestResult<PathBuf> {
    std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .map(PathBuf::from)
        .ok_or_else(|| "DEKOPON_PROVIDER_COMPONENT must name a freshly built component".into())
}
fn authorized(input: Value) -> TestResult<AuthorizedInvocation> {
    Ok(AuthorizationGate::new().authorize(
        ProposedInvocation::new(
            "heic-fixture".parse()?,
            "heic.convert".parse()?,
            Actor::Agent {
                agent: "fixture-agent".parse()?,
            },
            TraceId::new([1; 16])?,
            input,
        ),
        "heic".parse()?,
        "fixture".into(),
        "fixture".parse()?,
        "a".repeat(64),
        ExecutionConstraints {
            timeout_ms: 60_000,
            asset: Some(AssetConstraints {
                attach: true,
                ..Default::default()
            }),
            ..Default::default()
        },
    )?)
}
fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}
/// The named fixture as `chat-asset:1`, with the earlier results the gateway offers for it.
fn photo(
    name: &str,
    derived: Option<Vec<DerivedAsset>>,
) -> std::io::Result<(AssetInputs, UnixStream)> {
    photo_file(&fixture(name), derived)
}
fn photo_file(
    path: &Path,
    derived: Option<Vec<DerivedAsset>>,
) -> std::io::Result<(AssetInputs, UnixStream)> {
    let input = File::open(path)?;
    let (writer, reader) = UnixStream::pair()?;
    let inputs = AssetInputs {
        rows: vec![AssetRow {
            id: 1,
            content_type: "image/heic".into(),
            encoding: AssetEncoding::Identity,
            bytes: Some(input.metadata()?.len()),
            origin: "chat".into(),
            sent: false,
            derived,
        }],
        descriptors: vec![input.into()],
        streams: Some(Streams {
            stdin: None,
            stdout: writer.into(),
        }),
        ..Default::default()
    };
    Ok((inputs, reader))
}
#[test]
fn real_component_conforms_to_assets_and_stdio_contract() -> TestResult {
    conformance::<HeicProvider>(component()?).expect("asset + stdio and typed manifest");
    Ok(())
}
#[test]
fn component_has_only_assets_stdio_and_provider_export() -> TestResult {
    let output = Command::new("wasm-tools")
        .args(["component", "wit"])
        .arg(component()?)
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
    Ok(())
}
#[test]
fn missing_descriptor_is_refusal_not_successful_conversion() -> TestResult {
    let path = component()?;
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
    Ok(())
}

#[tokio::test]
async fn repeated_conversion_replays_the_first_result_without_converting_again() -> TestResult {
    let dir = tempfile::tempdir().unwrap();
    let limits = BrokerHostLimits {
        max_timeout: std::time::Duration::from_secs(60),
        ..Default::default()
    };
    let mut registry = BrokerProviderRegistry::load([component()?], limits)
        .await
        .unwrap();
    registry.set_assets(dekopon_http_host::asset::AssetDirectory::new(
        dir.path().into(),
        64 * 1024 * 1024,
    ));
    let manifest = registry.manifests().next().unwrap();
    let [convert] = manifest.capabilities.as_slice() else {
        panic!("one capability: {manifest:?}")
    };
    assert_eq!(convert.id.as_str(), "heic.convert");
    assert_eq!(convert.reuse, Reuse::Derived);

    let auto = json!({"source": "chat-asset:1", "format": "auto"});
    let (inputs, mut reader) = photo("flat-64.heic", Some(Vec::new()))?;
    let first = registry
        .invoke(authorized(auto.clone())?, None, inputs)
        .await
        .unwrap();
    let mut receipt = String::new();
    reader.read_to_string(&mut receipt).unwrap();
    let [converted] = first.assets.attached.as_slice() else {
        panic!("one attachment: {:?}", first.assets.attached)
    };
    let retained = DerivedAsset {
        id: 2,
        derivation: converted
            .derivation
            .clone()
            .expect("the first result is offered for reuse"),
    };

    let (inputs, mut reader) = photo("flat-64.heic", Some(vec![retained.clone()]))?;
    let second = registry
        .invoke(authorized(auto)?, None, inputs)
        .await
        .unwrap();
    let mut replayed = String::new();
    reader.read_to_string(&mut replayed).unwrap();
    assert!(second.assets.attached.is_empty(), "converted again");
    assert!(
        second.stderr.contains("chat-asset:2 reused"),
        "{}",
        second.stderr
    );
    assert_eq!(replayed, receipt);

    let (inputs, _reader) = photo("flat-64.heic", Some(vec![retained]))?;
    let png = registry
        .invoke(authorized(json!({"source": "chat-asset:1"}))?, None, inputs)
        .await
        .unwrap();
    assert_eq!(png.assets.attached.len(), 1, "another format converts");
    assert_eq!(png.assets.attached[0].content_type, "image/png");
    Ok(())
}

#[tokio::test]
async fn wasmtime_converts_a_48_megapixel_tiled_main10_photo_with_the_pi_fuel_budget() -> TestResult
{
    use dekopon_broker_host::{BrokerHostOptions, CompiledCacheMode};

    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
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
        BrokerProviderRegistry::load_with_options([component()?], limits.clone(), None, &options)
            .await
            .unwrap(),
    );
    options.compiled_cache_mode = CompiledCacheMode::Reader;
    let mut registry =
        BrokerProviderRegistry::load_with_options([component()?], limits, None, &options)
            .await
            .unwrap();
    registry.set_assets(dekopon_http_host::asset::AssetDirectory::new(
        dir.path().into(),
        64 * 1024 * 1024,
    ));
    let (inputs, mut reader) = photo("gradient-48mp.heic", None)?;
    let started = std::time::Instant::now();
    let result = registry
        .invoke(
            authorized(json!({"source": "chat-asset:1", "format": "auto"}))?,
            None,
            inputs,
        )
        .await
        .unwrap();
    assert_eq!(result.assets.attached.len(), 1);
    assert_eq!(result.assets.attached[0].content_type, "image/jpeg");
    assert!(result.assets.attached[0].bytes < 8 * 1024 * 1024);
    let receipt: Value = serde_json::from_reader(&mut reader)?;
    assert_eq!(receipt["shrunkFrom"], "8064x6048");
    eprintln!(
        "48 MP CWASM conversion took {:?}, output {} bytes",
        started.elapsed(),
        result.assets.attached[0].bytes
    );
    Ok(())
}

#[tokio::test]
async fn a_photo_of_exactly_100_mib_converts_within_512_mib_and_one_byte_more_is_refused()
-> TestResult {
    use dekopon_broker_host::BrokerHostOptions;

    const LIMIT: u64 = 100 * 1024 * 1024;
    let dir = tempfile::tempdir().unwrap();
    let limits = BrokerHostLimits {
        max_memory_bytes: 512 * 1024 * 1024,
        fuel: 30_000_000_000,
        max_timeout: std::time::Duration::from_secs(60),
        ..Default::default()
    };
    let options = BrokerHostOptions {
        max_total_memory_bytes: Some(512 * 1024 * 1024),
        ..Default::default()
    };
    let mut registry =
        BrokerProviderRegistry::load_with_options([component()?], limits, None, &options)
            .await
            .unwrap();
    registry.set_assets(dekopon_http_host::asset::AssetDirectory::new(
        dir.path().into(),
        64 * 1024 * 1024,
    ));

    // A trailing `free` box, which HEIF readers skip, fills the photo up to the limit.
    let path = dir.path().join("padded.heic");
    std::fs::copy(fixture("gradient-48mp.heic"), &path).unwrap();
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    let padding = u32::try_from(LIMIT - file.metadata().unwrap().len()).unwrap();
    file.write_all(&padding.to_be_bytes()).unwrap();
    file.write_all(b"free").unwrap();
    file.set_len(LIMIT).unwrap();

    let auto = json!({"source": "chat-asset:1", "format": "auto"});
    let (inputs, _reader) = photo_file(&path, None)?;
    let result = registry
        .invoke(authorized(auto.clone())?, None, inputs)
        .await
        .unwrap();
    let [converted] = result.assets.attached.as_slice() else {
        panic!("one attachment: {result:?}")
    };
    assert_eq!(converted.content_type, "image/jpeg");
    assert!(converted.bytes < 8 * 1024 * 1024);

    file.set_len(LIMIT + 1).unwrap();
    let (inputs, _reader) = photo_file(&path, None)?;
    let refused = registry
        .invoke(authorized(auto)?, None, inputs)
        .await
        .expect_err("one byte over the limit");
    let BrokerHostError::ProviderFailure { stderr, .. } = refused.error.as_ref() else {
        panic!("expected the provider's own refusal: {refused:?}")
    };
    assert_eq!(
        stderr,
        "This HEIC is 104857601 bytes; the limit is 104857600 bytes (100 MiB). \
         Ask for a smaller copy or a JPEG.\n"
    );
    Ok(())
}
