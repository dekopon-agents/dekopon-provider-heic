use super::*;
use dekopon_provider_sdk::asset::Info;
use dekopon_provider_sdk::provider;
use std::cell::RefCell;

struct Fake {
    bytes: Vec<u8>,
    info: Info,
    output: RefCell<Vec<u8>>,
    output_type: RefCell<String>,
    calls: RefCell<Vec<&'static str>>,
    fail: Option<&'static str>,
}
impl Fake {
    fn new(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.to_vec(),
            info: Info {
                id: Some(1),
                content_type: "image/heic".into(),
                encoding: Encoding::Identity,
                stored_bytes: Some(bytes.len() as u64),
                seekable: true,
                origin: "chat".into(),
                sent: false,
            },
            output: RefCell::new(vec![]),
            output_type: RefCell::new(String::new()),
            calls: RefCell::new(vec![]),
            fail: None,
        }
    }
    fn call(&self, name: &'static str) -> Result<(), HeicError> {
        self.calls.borrow_mut().push(name);
        if self.fail == Some(name) {
            Err(error("denied", "fake failure"))
        } else {
            Ok(())
        }
    }
}
impl AssetAccess for Fake {
    type Input = ();
    type Output = ();
    fn open(&self, r: &str) -> Result<(), HeicError> {
        assert_eq!(r, "chat-asset:1");
        self.call("open")
    }
    fn info(&self, _: &()) -> Info {
        self.info.clone()
    }
    fn read_all(&self, _: &()) -> Result<Vec<u8>, HeicError> {
        self.call("read_all")?;
        Ok(self.bytes.clone())
    }
    fn allocate(&self, ty: &str, encoding: Encoding) -> Result<(), HeicError> {
        self.output_type.replace(ty.into());
        assert!(matches!(encoding, Encoding::Identity));
        self.call("allocate")
    }
    fn write_all(&self, _: &(), bytes: &[u8]) -> Result<(), HeicError> {
        self.call("write_all")?;
        self.output.replace(bytes.to_vec());
        Ok(())
    }
    fn attach(&self, _: ()) -> Result<Info, HeicError> {
        self.call("attach")?;
        Ok(Info {
            id: None,
            content_type: self.output_type.borrow().clone(),
            encoding: Encoding::Identity,
            stored_bytes: Some(self.output.borrow().len() as u64),
            origin: "provider:heic.convert".into(),
            ..self.info.clone()
        })
    }
}
fn invoke(f: &Fake) -> Result<Value, HeicError> {
    convert_with(
        Input {
            source: "chat-asset:1".into(),
            format: OutputFormat::Png,
        },
        f,
    )
}
fn checked(input: Value, f: &Fake) -> Result<Value, HeicError> {
    let input = serde_json::from_value(input)
        .map_err(|_| error("invalid-input", "expected only a string source field"))?;
    convert_with(input, f)
}
fn assert_reference(bytes: &[u8], reference: &[u8], dimension: u32, tolerance: u8) {
    let decode = |bytes: &[u8]| {
        let mut r = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; r.output_buffer_size().unwrap()];
        let info = r.next_frame(&mut pixels).unwrap();
        pixels.truncate(info.buffer_size());
        (info, pixels)
    };
    let (info, pixels) = decode(bytes);
    let (refinfo, reference) = decode(reference);
    assert_eq!((info.width, info.height), (dimension, dimension));
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(refinfo.color_type, png::ColorType::Rgb);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    assert_eq!(refinfo.bit_depth, png::BitDepth::Eight);
    assert_eq!(pixels.len() / 4, reference.len() / 3);
    for (actual, expected) in pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(reference.as_chunks::<3>().0)
    {
        assert_eq!(actual[3], 255);
        for c in 0..3 {
            assert!(actual[c].abs_diff(expected[c]) <= tolerance);
        }
    }
}
#[test]
fn real_fixtures_flow_through_handles_and_attach_metadata_only() {
    for (bytes, reference, dimension, tolerance) in [
        (
            include_bytes!("../tests/fixtures/flat-64.heic").as_slice(),
            include_bytes!("../tests/fixtures/flat-64.ref.png").as_slice(),
            64,
            8,
        ),
        (
            include_bytes!("../tests/fixtures/gradient-512.heic").as_slice(),
            include_bytes!("../tests/fixtures/gradient-512.ref.png").as_slice(),
            512,
            16,
        ),
    ] {
        let f = Fake::new(bytes);
        let out = invoke(&f).unwrap();
        assert_reference(&f.output.borrow(), reference, dimension, tolerance);
        assert_eq!(
            *f.calls.borrow(),
            ["open", "read_all", "allocate", "write_all", "attach"]
        );
        assert_eq!(out["width"], dimension);
        assert_eq!(out["height"], dimension);
        assert!(out.get("shrunkFrom").is_none());
        assert_eq!(out["assetNote"]["id"], Value::Null);
        assert_eq!(out["assetNote"]["contentType"], "image/png");
        assert_eq!(out["assetNote"]["bytes"], f.output.borrow().len());
        assert!(out.get("attachments").is_none());
        assert!(serde_json::to_vec(&out).unwrap().len() < 1024);
    }
}
#[test]
fn base64_storage_is_decoded_by_the_handle_not_by_the_provider() {
    let bytes = include_bytes!("../tests/fixtures/flat-64.heic");
    let mut f = Fake::new(bytes);
    f.info.encoding = Encoding::Base64;
    f.info.stored_bytes = Some((bytes.len().div_ceil(3) * 4) as u64);
    let out = invoke(&f).unwrap();
    assert_eq!(out["width"], 64);
    assert_eq!(out["assetNote"]["bytes"], f.output.borrow().len());
    assert!(out.get("attachments").is_none());
}
#[test]
fn closed_input_and_reference_validation_precede_imports() {
    let f = Fake::new(&[]);
    for input in [
        json!({}),
        json!({"source":42}),
        json!({"source":"chat-asset:1","extra":true}),
        json!({"source":"data:image/heic;base64,PRIVATE"}),
        json!({"source":"https://private/a"}),
        json!({"source":"/private/a"}),
        json!({"source":"chat-asset:"}),
        json!({"source":"chat-asset:-1"}),
        json!({"source":"chat-asset:18446744073709551616"}),
    ] {
        let e = checked(input, &f).unwrap_err();
        assert!(!format!("{e:?}").contains("PRIVATE"));
    }
    assert!(f.calls.borrow().is_empty());
}
#[test]
fn input_ceiling_is_checked_before_read_and_against_decoded_bytes() {
    for encoding in [Encoding::Identity, Encoding::Base64] {
        let mut f = Fake::new(&[]);
        f.info.encoding = encoding;
        let limit = if matches!(encoding, Encoding::Identity) {
            MAX_INPUT_BYTES
        } else {
            MAX_INPUT_BYTES.div_ceil(3) * 4
        };
        let over = if matches!(encoding, Encoding::Identity) {
            "This HEIC is 104857601 bytes; the limit is 104857600 bytes (100 MiB). \
             Ask for a smaller copy or a JPEG."
        } else {
            // One more base64 group than the limit needs.
            "This HEIC is about 104857605 bytes; the limit is 104857600 bytes (100 MiB). \
             Ask for a smaller copy or a JPEG."
        };
        let unknown = "This HEIC has no known size; the limit is 104857600 bytes (100 MiB). \
                       Ask for a smaller copy or a JPEG.";
        let step = if matches!(encoding, Encoding::Identity) {
            1
        } else {
            4
        };
        for (len, message) in [(None, unknown), (Some((limit + step) as u64), over)] {
            f.info.stored_bytes = len;
            let refusal = invoke(&f).unwrap_err();
            assert_eq!(refusal.code, "input-limit");
            assert_eq!(refusal.to_string(), message);
        }
        assert!(!f.calls.borrow().contains(&"read_all"));
        f.info.stored_bytes = Some(limit as u64);
        assert!(format!("{:?}", invoke(&f).unwrap_err()).contains("invalid-heic"));
        assert!(f.calls.borrow().contains(&"read_all"));
    }
    let mut f = Fake::new(&vec![0; MAX_INPUT_BYTES + 1]);
    f.info.stored_bytes = Some(MAX_INPUT_BYTES as u64);
    let refusal = invoke(&f).unwrap_err();
    assert_eq!(refusal.code, "input-limit");
    assert_eq!(
        refusal.to_string(),
        "This HEIC is 104857601 bytes; the limit is 104857600 bytes (100 MiB). \
         Ask for a smaller copy or a JPEG."
    );
    assert!(!f.calls.borrow().contains(&"allocate"));
    let f = Fake::new(&vec![0; MAX_INPUT_BYTES]);
    assert!(format!("{:?}", invoke(&f).unwrap_err()).contains("invalid-heic"));
    assert!(f.calls.borrow().contains(&"read_all"));
}
#[test]
fn failures_do_not_retry_or_attach_partial_outputs() {
    let calls = ["open", "read_all", "allocate", "write_all", "attach"];
    for (i, fail) in calls.iter().enumerate() {
        let mut f = Fake::new(include_bytes!("../tests/fixtures/flat-64.heic"));
        f.fail = Some(fail);
        assert!(invoke(&f).is_err());
        assert_eq!(*f.calls.borrow(), calls[..=i]);
    }
}
#[test]
fn invalid_truncated_and_oversized_dimensions_refuse_before_allocation() {
    let bytes = include_bytes!("../tests/fixtures/flat-64.heic");
    for end in [0, 12, 32, 100, bytes.len() - 16] {
        let f = Fake::new(&bytes[..end]);
        assert!(invoke(&f).is_err());
        assert!(!f.calls.borrow().contains(&"allocate"));
    }
    let over = [
        (8193_u32, 64_u32),
        (64, 8193),
        (8192, 6145),
        (u32::MAX, u32::MAX),
    ];
    for (width, height) in over {
        let mut bytes = bytes.to_vec();
        let ispe = bytes.windows(4).position(|b| b == b"ispe").unwrap();
        bytes[ispe + 8..ispe + 12].copy_from_slice(&width.to_be_bytes());
        bytes[ispe + 12..ispe + 16].copy_from_slice(&height.to_be_bytes());
        let f = Fake::new(&bytes);
        let refusal = invoke(&f).unwrap_err();
        assert_eq!(refusal.code, "dimension-limit");
        assert_eq!(
            refusal.to_string(),
            format!(
                "This HEIC is {width}x{height} pixels; the limit is 8192 on a side and 48 Mi pixels in all. \
                 Ask for a smaller copy or a JPEG."
            )
        );
        assert!(!f.calls.borrow().contains(&"allocate"));
    }
    for (w, h) in [
        (1, 1),
        (1352, 2185),
        (4032, 3024),
        (8064, 6048),
        (8192, 6144),
    ] {
        assert!(dimensions("This HEIC", w, h).is_ok());
    }
    for (w, h) in [(0, 1), (1, 0), (8193, 1), (1, 8193), (8192, 8192)] {
        assert!(dimensions("This HEIC", w, h).is_err());
    }
}

#[test]
fn auto_attaches_an_editor_compatible_jpeg_for_an_opaque_photo() {
    let f = Fake::new(include_bytes!("../tests/fixtures/flat-64.heic"));
    let result = checked(json!({"source": "chat-asset:1", "format":"auto"}), &f).unwrap();
    assert_eq!(result["format"], "jpeg");
    assert_eq!(result["assetNote"]["contentType"], "image/jpeg");
    let output = f.output.borrow();
    let pixels = oxideav_mjpeg::decode(&output).unwrap();
    assert_eq!((pixels.width, pixels.height), (64, 64));
    assert!(f.output.borrow().starts_with(&[0xff, 0xd8, 0xff]));
}

#[test]
fn auto_uses_png_and_preserves_the_alpha_plane() {
    let f = Fake::new(include_bytes!("../tests/fixtures/alpha-64.heic"));
    let result = checked(json!({"source":"chat-asset:1","format":"auto"}), &f).unwrap();
    assert_eq!(result["assetNote"]["contentType"], "image/png");
    let data = f.output.borrow();
    let mut reader = png::Decoder::new(std::io::Cursor::new(data.as_slice()))
        .read_info()
        .unwrap();
    let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut rgba).unwrap();
    assert!(rgba[3] <= 8);
    assert!(rgba[(32 * 64 + 16) * 4 + 3] >= 247);
}

#[test]
fn a_tiled_main10_48_megapixel_photo_is_downsampled_for_editing() {
    let photo = include_bytes!("../tests/fixtures/gradient-48mp.heic");
    let info = heic_rs::probe(photo).unwrap();
    assert!(info.is_grid);
    assert_eq!(info.bit_depth, 10);
    assert_eq!((info.width, info.height), (8064, 6048));
    let f = Fake::new(photo);
    let result = checked(json!({"source":"chat-asset:1","format":"auto"}), &f).unwrap();
    assert_eq!(result["width"], 3072);
    assert_eq!(result["height"], 2304);
    assert_eq!(result["shrunkFrom"], "8064x6048");
    assert_eq!(result["assetNote"]["contentType"], "image/jpeg");
    assert!(f.output.borrow().len() < MAX_OUTPUT_BYTES);
}

#[test]
fn a_rotated_png_reports_the_displayed_size() {
    let mut photo = include_bytes!("../tests/fixtures/gradient-48mp.heic").to_vec();
    let irot = photo.windows(4).position(|b| b == b"irot").unwrap();
    photo[irot + 4] = 1;
    let result = invoke(&Fake::new(&photo)).unwrap();
    assert_eq!(result["height"], 2560);
    assert_eq!(result["shrunkFrom"], "6048x8064");
}

#[test]
fn a_png_shrunk_only_to_fit_the_byte_limit_reports_its_original_size() {
    // Incompressible RGBA pixels below the PNG edge limit.
    let mut seed = 1_u32;
    let (width, height) = (2048, 1152);
    let mut data = vec![0; (width * height * 4) as usize];
    for byte in &mut data {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *byte = (seed >> 24) as u8;
    }
    let image = heic_rs::Image {
        width,
        height,
        layout: heic_rs::PixelLayout::Rgba8,
        data,
    };
    let result = encode_and_attach(image, true, (width, height), &Fake::new(&[])).unwrap();
    assert!(result["width"].as_u64().unwrap() < u64::from(width));
    assert_eq!(result["shrunkFrom"], "2048x1152");
}

#[test]
fn rejects_a_grid_whose_payload_disagrees_with_the_declared_size() {
    let mut photo = include_bytes!("../tests/fixtures/gradient-48mp.heic").to_vec();
    let size = b"ispe\0\0\0\0\0\0\x1f\x80\0\0\x17\xa0";
    let ispe = photo
        .windows(size.len())
        .position(|window| window == size)
        .unwrap();
    photo[ispe + 11] -= 1;
    let fake = Fake::new(&photo);
    assert_eq!(invoke(&fake).unwrap_err().code, "invalid-heic");
    assert!(fake.output.borrow().is_empty());
}

#[test]
fn bounded_output_and_manifest_contract() {
    let mut w = BoundedOutput(vec![0; MAX_OUTPUT_BYTES - 1]);
    assert!(w.write_all(&[0, 1]).is_err());
    w.write_all(&[1]).unwrap();
    assert_eq!(w.0.len(), MAX_OUTPUT_BYTES);
    assert!(w.write_all(&[2]).is_err());
    let manifest = provider::manifest::<HeicProvider>().unwrap();
    assert_eq!(manifest.capabilities.len(), 1);
    assert_eq!(
        manifest.capabilities[0].input_schema["additionalProperties"],
        false
    );
    assert_eq!(manifest.capabilities[0].effect, EffectKind::LocalWrite);
    assert_eq!(manifest.capabilities[0].risk, RiskLevel::Low);
}
#[test]
fn stdout_has_one_newline_and_closed_pipe_fails() {
    let mut output = Vec::new();
    let value = json!({"format":"png","assetNote":{"id":null}});
    emit(&value, &mut output).unwrap();
    let mut expected = serde_json::to_vec(&value).unwrap();
    expected.push(b'\n');
    assert_eq!(output, expected);
    struct Closed;
    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "secret",
            ))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let e = emit(&value, &mut Closed).unwrap_err();
    assert_eq!(e.code, "output-closed");
    assert!(!e.to_string().contains("secret"));
}
#[test]
fn command_requires_one_reference_and_no_stdin() {
    use dekopon_provider_sdk::CommandRunOutcome;
    for (argv, piped) in [
        (vec!["chat-asset:1".into()], true),
        (vec!["https://example.com/a".into()], false),
        (vec!["chat-asset:1".into(), "chat-asset:2".into()], false),
    ] {
        assert!(matches!(
            provider::command::<HeicProvider>(&argv, piped),
            CommandRunOutcome::Failed { .. } | CommandRunOutcome::Rendered { status: 2, .. }
        ));
    }
    let CommandRunOutcome::Rendered { stdout, .. } =
        provider::command::<HeicProvider>(&["--help".into()], false)
    else {
        panic!("help page")
    };
    assert!(stdout.contains("up to 100 MiB input"));
    assert!(stdout.contains("heic --format auto chat-asset:1"));
    for term in ["2560", "3072", "8 MiB", "shrunkFrom", "512 KiB", "4096"] {
        assert!(stdout.contains(term), "{term}");
    }
    let CommandRunOutcome::Proposed { input, .. } =
        provider::command::<HeicProvider>(&["chat-asset:18446744073709551615".into()], false)
    else {
        panic!("max u64 reference")
    };
    assert_eq!(input["source"], "chat-asset:18446744073709551615");
}
