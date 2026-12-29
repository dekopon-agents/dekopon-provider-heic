# HEIC provider

`heic.convert` reads a broker-owned HEIC asset and attaches a reusable JPEG or PNG asset. Command word `heic`; effect **local-write**, risk **Low**. Uses Dekopon SDK/testkit 0.111.0 and the stdio provider interface. No filesystem paths, network requests, subprocesses, credentials or durable storage.

```sh
heic --format auto chat-asset:1
# If separately authorized, send the actual reference reported by the gateway:
asset send <returned-asset-id>
```

The input is `{"source":"chat-asset:1","format":"auto"}`. The format defaults to `png`.
Auto produces JPEG for opaque photos and PNG for photos with alpha. The gateway supplies the descriptor for the authorized conversation asset.

The converter samples tiled HEVC photos without composing a full-resolution image. It writes metadata JSON followed by one newline to stdout, for example:

```json
{"format":"jpeg","width":3072,"height":2304,"shrunkFrom":"8064x6048","bytes":400307,"assetNote":{"id":null,"contentType":"image/jpeg","bytes":400307}}
```

The attach handle has no conversation ID yet. The gateway numbers it and appends its own reference note. **Attach is not send**: delivery requires a separately authorized `asset.send`. Results never contain an `attachments` envelope or image bytes. Failed imports propagate without retry; unattached writers are discarded.

A conversion depends only on the photo's bytes, the requested format and this component, so `heic.convert` declares `Reuse::Derived`. Dekopon can then answer a repeated request with the attachment it already holds and the same metadata, without converting again. It does not reuse an attachment that was already sent. The component needs a Dekopon 0.111.0 or newer host; older ones refuse its manifest.

## Bounds and decoder safety

- HEIC/HEIF still input up to 100 MiB decoded, 8192 pixels per edge, and 48 Mi pixels.
- The long edge is at most 3072 pixels for JPEG or 2560 for PNG. Default PNG keeps the original size for inputs up to 512 KiB and 4096 pixels per edge if the output fits 8 MiB.
- The converter shrinks the image further if needed to fit 8 MiB. Only a smaller copy has `shrunkFrom` on stdout, giving the original displayed width and height in pixels after cropping and rotation. `width` and `height` describe the copy.
- Applies HEIF crop, rotation, and mirroring. Encodes the SDR image and preserves alpha with PNG.

Host isolation is mandatory for untrusted photos. The Wasm memory, fuel, and deadline limits can refuse a file within the input ceilings: allow memory for the file plus about 50 MB, and about 100 billion fuel for a detailed 48-megapixel photo of 66 MB. The decoder handles 8-bit and Main10 HEVC stills and excludes image sequences, AVIF, and ProRAW. HDR gain maps, ICC transforms, and EXIF-only orientation are outside the conversion contract.

## Example authorization

Illustrative broker constraints; Cedar must independently allow the principal and capability:

```yaml
capabilities:
  heic:
    constraints:
      timeoutMs: 30000
    capabilities:
      heic.convert:
        constraints:
          asset:
            attach: true
```

The host-wide `hostLimits.maxOutputBytes` bounds stdout; there is no per-provider `maxOutputBytes` key.

Reading a passed input requires no separate asset read grant. No HTTP/storage grants are needed. Send/remove grants are not implied by attach. Configure the broker's asset directory separately. Legacy `providerAttachments`/`chatAssetInputs` route settings are not used.

## Build and tests

Use the pinned Rust toolchain and shared provider-workflows build script:

```sh
cargo fmt --all --check
cargo deny --all-features check bans licenses sources advisories
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --package dekopon-heic-provider --lib --target wasm32-unknown-unknown -- -D warnings
/path/to/provider-workflows/build.sh
DEKOPON_PROVIDER_COMPONENT="$PWD/heic-provider.wasm" cargo test --locked
```

Component ABI is wasm32-unknown-unknown with Wasm SIMD128, `dekopon:asset/asset@0.1.0` and `dekopon:stdio/streams@0.1.0` imports, and the provider 0.4 describe/invoke/run-command exports. SDK/testkit are crates.io `=0.111.0`. CI/release uses provider-workflows at its effective `main` revision.

Native tests cover bounds, original PNG output, and auto JPEG output. The component tests exercise a broker-authorized 48 MP Main10 tile conversion, the same photo padded to the input limit within 512 MiB of memory, the replay of a repeated conversion and descriptor admission. Fixture provenance is in `tests/fixtures/README.md`.
