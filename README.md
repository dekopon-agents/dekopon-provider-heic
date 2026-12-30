# HEIC photos for Dekopon

With `heic`, a [Dekopon](https://github.com/dekopon-agents/dekopon) agent can turn an iPhone's HEIC photo
into a JPEG or PNG it can inspect. The copy joins the chat's files. Sending it needs the
[asset](https://github.com/dekopon-agents/dekopon-provider-asset) plugin and its `asset.send` grant.

## Install

Hosts older than Dekopon 0.111.0 refuse the plugin's manifest.

If `broker.yaml` already uses `providerSet`, [install by digest](https://dekopon-agents.github.io/providers/ship/#install).
Add `ghcr.io/dekopon-agents/provider-heic` to your full `providers.yaml` and skip to step 2.
Adapt the starter's grants and instructions to your principal and agent.

1. The [starter](https://github.com/dekopon-agents/dekopon#try-it) needs its local `cli-probe` Wasm,
   so install HEIC as a file too. In the directory `render.py` made, download and check the plugin.

   ```sh
   cd providers
   base=https://github.com/dekopon-agents/dekopon-provider-heic/releases/latest/download
   curl -fsSLO "$base/heic-provider.wasm"
   curl -fsSLO "$base/heic-provider.wasm.sha256"
   chmod 600 heic-provider.wasm
   shasum -a 256 -c heic-provider.wasm.sha256
   cd ..
   ```

   Add this under `providers:` in `broker.yaml`.

   ```yaml
     - providers/heic-provider.wasm
   ```

2. For either install, add this under `capabilities:` in `broker.yaml`

   ```yaml
     heic:
       constraints: {timeoutMs: 120000}
       capabilities:
         heic.convert: {constraints: {asset: {attach: true}}}
   ```

   and this at the top level. A tiled 48-megapixel iPhone photo needs about 100 billion fuel and
   its own size plus 50 MB of memory. Untiled photos need much more memory. Give `rootPath` a
   directory of its own, because **the broker empties it every time it starts**.

   ```yaml
   assets: {rootPath: broker-assets, maxInFlightBytes: 8388608}
   hostLimits:
     maxTimeoutMs: 120000
     maxMemoryBytes: 268435456
     fuelByCapability:
       heic.convert: 100000000000
   ```

3. In `policies.cedar`, let `alice` use `heic` through `starter`.

   ```cedar
   @id("starter-heic")
   permit(principal == Dekopon::Principal::"alice",
          action == Dekopon::Action::"heic.convert",
          resource == Dekopon::Provider::"heic")
   when { context has via && context.via == "dekopon-gatewayd"
        && context has agent && context.agent == "starter" };
   ```

4. In `catalog.yaml`, remove “one command:” and “no other capabilities and” from `instructions`.
   Keep the `probe` directions and add “You can also run `heic` on a chat photo. Start with `heic --help`.”
   To let the model see pictures, add `modalities: [image]` beside `classes` in `gatewayd.yaml`.

5. For a local install, run `dekopon-brokerd check broker.yaml`. For a digest install, use a private
   check directory separate from the live store.

   ```sh
   dekopon-brokerd check broker.yaml --provider-set providers.yaml --store ./check-store
   ```

   After a digest check, use your usual `provider sync` to update the live lock and store.

   For the starter, follow its instructions to start the broker and gateway.
   Save a HEIC photo without transparency as `photo.heic` in the starter directory and ask.

   ```sh
   dekopon-gatewayd fauxlack post --from alice --in dalice --file photo.heic 'Make this a JPEG and tell me what is in it.'
   ```

## What it leaves open

- The broker's sandbox and resource limits contain the decoder when it opens untrusted photos.
  Raise the limits only as needed.
- An HDR photo comes out in standard range, and its colour profile isn't applied. A photo that is only
  turned by its EXIF data stays unturned.

## Licence

[MIT](LICENSE).

Report a security hole
[privately, in the main repository](https://github.com/dekopon-agents/dekopon/security/advisories/new),
not in a public issue.
