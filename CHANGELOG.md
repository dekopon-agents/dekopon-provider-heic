# Changelog

## [0.5.0] - 2026-12-22

- Declare a conversion reusable, so Dekopon answers a repeated request with the attachment it already has. The component needs Dekopon 0.111.0 or newer.

## [0.4.1] - 2026-12-06

- Update the SDK and test harness to Dekopon 0.106.0 and patched Wasmtime while preserving the image budget.

## [0.3.1] - 2026-10-08

- Update the Dekopon SDK and testkit pins to 0.36.0; keep the HEIC command and component interface unchanged.

## [0.3.0] - 2026-10-06

- Move heic.convert to typed stdio proposals and JSON-line receipts while preserving bounded asset attachment.
- Require only SDK Assets and stdio imports, with component conformance and native pixel-reference coverage.
- Malformed heic arguments return the SDK's standard usage error, which names the rejected argument.

## [0.2.0] - 2026-09-20

- Move to Dekopon SDK/testkit 0.18.0. Read only chat asset handles and attach reusable PNG outputs without byte envelopes; attachment now declares a local-write effect.
- Preserve the 512 KiB HEIC input, dimension and 8 MiB PNG bounds; test handle I/O natively and component proposals/refusals.
- Add shared release workflows for the first tagged release.

## [0.1.0] - 2026-09-20

- Experimental bounded HEIC decoder foundation (untagged).
