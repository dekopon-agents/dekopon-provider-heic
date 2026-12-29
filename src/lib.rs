//! Bounded HEIC conversion through broker-owned assets. Host isolation is mandatory for decoding.
mod assets;
mod decode;
use assets::{AssetAccess, Host};
use clap::{Parser, ValueEnum};
use dekopon_provider_sdk::asset::Encoding;
use dekopon_provider_sdk::provider::{
    Assets, Capability, Code, Failure, Proposal, Provider, Stdout, Usage,
};
use dekopon_provider_sdk::{EffectKind, Reuse, RiskLevel};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{borrow::Cow, fmt, io::Write};

const MAX_INPUT_BYTES: usize = 100 * 1024 * 1024;
const MAX_SOURCE: usize = 31;
const MAX_DIMENSION: u32 = 8192;
const MAX_PIXELS: u64 = 48 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_OUTPUT_EDGE: u32 = 3072;

#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize, ValueEnum,
)]
#[serde(rename_all = "lowercase")]
enum OutputFormat {
    #[default]
    Png,
    Auto,
}

impl OutputFormat {
    fn is_png(&self) -> bool {
        *self == Self::Png
    }
}

#[derive(Parser)]
#[command(
    name = "heic",
    version,
    about = "Convert a HEIC still photo to an image asset, up to 100 MiB input and 48 Mi pixels",
    after_help = "Example: heic --format auto chat-asset:1\n\n\
        A photo comes back at most 2560 pixels on its long edge as PNG, or 3072 as JPEG \
        (--format auto), and smaller if it would be over 8 MiB. The answer then has shrunkFrom, \
        its original size. Default PNG keeps the size of inputs up to 512 KiB and 4096 pixels \
        per side if the output fits 8 MiB.\n\n\
        A large photo can take a minute or more. Host resource limits may refuse smaller images. \
        Attaches a reusable asset; use asset send to deliver it."
)]
pub struct HeicArgs {
    /// Select JPEG for opaque photos and PNG when alpha is present.
    #[arg(long, value_enum, default_value = "png")]
    format: OutputFormat,
    /// A positional `chat-asset:<N>` reference, not a URL or path
    #[arg(value_name = "SOURCE")]
    source: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
    /// `chat-asset:<N>`; at most 100 MiB decoded HEIC input
    #[schemars(length(min = 12, max = 31), regex(pattern = "^chat-asset:[0-9]+$"))]
    source: String,
    #[serde(default, skip_serializing_if = "OutputFormat::is_png")]
    format: OutputFormat,
}

#[derive(Debug)]
pub struct HeicError {
    code: &'static str,
    message: Cow<'static, str>,
}
impl fmt::Display for HeicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl Failure for HeicError {
    fn code(&self) -> Code {
        Code::new(self.code)
    }
}
fn error(code: &'static str, message: impl Into<Cow<'static, str>>) -> HeicError {
    HeicError {
        code,
        message: message.into(),
    }
}
/// `size` completes "This HEIC ...", in bytes so that one byte over still reads as over.
fn input_limit(size: impl fmt::Display) -> HeicError {
    error(
        "input-limit",
        format!(
            "This HEIC {size}; the limit is {MAX_INPUT_BYTES} bytes ({} MiB). \
             Ask for a smaller copy or a JPEG.",
            MAX_INPUT_BYTES / (1024 * 1024)
        ),
    )
}
fn reference(source: &str) -> Result<(), HeicError> {
    let digits = source.strip_prefix("chat-asset:").unwrap_or("");
    if source.len() > MAX_SOURCE
        || digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || digits.parse::<u64>().is_err()
    {
        return Err(error(
            "invalid-source",
            "source must be chat-asset:<N>; data URLs, paths and URLs are unsupported",
        ));
    }
    Ok(())
}

/// Provider entry point; native decoding is intended for trusted test fixtures only.
pub struct HeicProvider;
/// One local attachment, never a send.
pub struct Convert;
impl Provider for HeicProvider {
    const ID: &'static str = "heic";
    const COMMAND_WORDS: &'static [&'static str] = &["heic"];
    const DESCRIPTION: &'static str = "Convert HEIC photos to reusable JPEG or PNG assets";
    type Args = HeicArgs;
    type Capabilities = (Convert,);
    fn propose(args: Self::Args, stdin_piped: bool) -> Result<Proposal<Self>, Usage> {
        if stdin_piped {
            return Err(Usage::new(
                "stdin is unsupported; supply one source argument",
            ));
        }
        let source = args
            .source
            .ok_or_else(|| Usage::new("supply one positional chat-asset:<N> reference"))?;
        reference(&source).map_err(|_| Usage::new("source must be chat-asset:<N>"))?;
        Ok(Proposal::to::<Convert>(Input {
            source,
            format: args.format,
        }))
    }
}
impl Capability for Convert {
    type Provider = HeicProvider;
    const NAME: &'static str = "convert";
    const DESCRIPTION: &'static str = "Convert up to 100 MiB HEIC to a JPEG or PNG attachment, up to 3072 pixels on its long edge.";
    const EFFECT: EffectKind = EffectKind::LocalWrite;
    const RISK: RiskLevel = RiskLevel::Low;
    const REUSE: Reuse = Reuse::Derived;
    type Input = Input;
    type Needs = Assets;
    type Error = HeicError;
    fn run(input: Input, assets: Assets, out: &mut Stdout) -> Result<(), HeicError> {
        let value = convert_with(input, &Host(assets))?;
        emit(&value, out)
    }
}
fn emit(value: &Value, out: &mut impl Write) -> Result<(), HeicError> {
    serde_json::to_writer(&mut *out, value)
        .map_err(|_| error("output-closed", "stdout's reader has gone"))?;
    out.write_all(b"\n")
        .map_err(|_| error("output-closed", "stdout's reader has gone"))
}
fn convert_with(input: Input, assets: &impl AssetAccess) -> Result<Value, HeicError> {
    reference(&input.source)?;
    let handle = assets.open(&input.source)?;
    let info = assets.info(&handle);
    let stored_limit = match info.encoding {
        Encoding::Identity => MAX_INPUT_BYTES,
        Encoding::Base64 => MAX_INPUT_BYTES.div_ceil(3) * 4,
    };
    match info.stored_bytes {
        None => return Err(input_limit("has no known size")),
        Some(stored) if stored > stored_limit as u64 => {
            return Err(input_limit(match info.encoding {
                Encoding::Identity => format!("is {stored} bytes"),
                Encoding::Base64 => format!("is about {} bytes", stored / 4 * 3),
            }));
        }
        Some(_) => {}
    }
    let bytes = assets.read_all(&handle)?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(input_limit(format_args!("is {} bytes", bytes.len())));
    }
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return Err(error(
            "invalid-heic",
            "source has no HEIF file-type signature",
        ));
    }
    let info = heic_rs::probe(&bytes)
        .map_err(|_| error("invalid-heic", "HEIC metadata is invalid or unsupported"))?;
    dimensions("This HEIC", info.width, info.height)?;
    dimensions(
        "The coded image in this HEIC",
        info.coded_width,
        info.coded_height,
    )?;
    if matches!(
        info.brand,
        heic_rs::Brand::Hevc | heic_rs::Brand::Msf1 | heic_rs::Brand::Avif
    ) {
        return Err(error(
            "unsupported-heic",
            "only HEVC still photos are supported",
        ));
    }
    let png = input.format == OutputFormat::Png || info.has_alpha;
    let max_edge = if !png {
        MAX_OUTPUT_EDGE
    } else if input.format == OutputFormat::Png
        && bytes.len() <= 512 * 1024
        && info.coded_width.max(info.coded_height) <= 4096
        && info.width.max(info.height) <= 4096
    {
        4096
    } else {
        2560
    };
    let image = decode::photo(&bytes, &info, png, max_edge)?;
    encode_and_attach(image, png, (info.width, info.height), assets)
}

fn encode_and_attach(
    image: heic_rs::Image,
    png: bool,
    (width, height): (u32, u32),
    assets: &impl AssetAccess,
) -> Result<Value, HeicError> {
    let (image, output) = encode(image, png)?;
    let (format, content_type) = if png {
        ("png", "image/png")
    } else {
        ("jpeg", "image/jpeg")
    };
    let writer = assets.allocate(content_type, Encoding::Identity)?;
    assets.write_all(&writer, &output)?;
    let attached = assets.attach(writer)?;
    let mut result = json!({"format":format,"width":image.width,"height":image.height,"bytes":output.len(),
        "assetNote":{"id":attached.id,"contentType":attached.content_type,"bytes":attached.stored_bytes}});
    if image.width < width || image.height < height {
        result["shrunkFrom"] = json!(format!("{width}x{height}"));
    }
    Ok(result)
}

fn encode(mut image: heic_rs::Image, png: bool) -> Result<(heic_rs::Image, Vec<u8>), HeicError> {
    loop {
        let output = if png {
            let mut output = BoundedOutput(Vec::new());
            encode_png(&image, &mut output).map(|()| output.0)
        } else {
            oxideav_mjpeg::encoder::encode_jpeg_rgb24(
                image.width,
                image.height,
                &image.data,
                image.width as usize * 3,
                88,
            )
            .map_err(|_| ())
        };
        if let Ok(output) = output
            && output.len() <= MAX_OUTPUT_BYTES
        {
            return Ok((image, output));
        }
        if image.width.max(image.height) <= 768 {
            return Err(error(
                "encode-failed",
                "could not encode the converted image",
            ));
        }
        image = decode::reduce(image, 3, 4);
    }
}

fn encode_png(image: &heic_rs::Image, out: &mut BoundedOutput) -> Result<(), ()> {
    let mut encoder = png::Encoder::new(out, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|_| ())?;
    writer.write_image_data(&image.data).map_err(|_| ())?;
    writer.finish().map_err(|_| ())
}
fn dimensions(subject: &str, width: u32, height: u32) -> Result<(), HeicError> {
    if width == 0
        || height == 0
        || width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(error(
            "dimension-limit",
            format!(
                "{subject} is {width}x{height} pixels; the limit is {MAX_DIMENSION} on a side \
                 and {} Mi pixels in all. Ask for a smaller copy or a JPEG.",
                MAX_PIXELS / (1024 * 1024)
            ),
        ));
    }
    Ok(())
}
struct BoundedOutput(Vec<u8>);
impl Write for BoundedOutput {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_OUTPUT_BYTES.saturating_sub(self.0.len()) {
            return Err(std::io::Error::other("PNG output limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
mod guest {
    dekopon_provider_sdk::export!(super::HeicProvider);
}
#[cfg(test)]
mod tests;
