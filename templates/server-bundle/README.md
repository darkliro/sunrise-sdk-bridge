# Sunrise Server Bundle Template

Turnkey native build template for a self-hosted Sunrise Minecraft server. It compiles one native server bundle from `sunrise-server.toml` in GitHub Actions or Docker BuildKit. No Rust toolchain is needed on the admin host and WASM is rejected at validation and packaging time.

## Files

- `sunrise-server.toml` — starter bundle manifest pinned to Sunrise `v0.9.0` (`608da278572b173ce8ad16035da8e1691347cd08`), SDK `8.2.0`, bridge `0.9.1`, and the `sunrise-perms` `0.1.0` catalog plugin.
- `.github/workflows/sunrise-build.yml` — reusable pinned workflow: validates the manifest, emits the native project, builds with Cargo cache keys, writes `SHA256SUMS` + `sunrise-server.manifest.json`, rejects WASM, uploads the release bundle, and creates a GitHub build-provenance attestation.
- `Dockerfile` — multi-stage BuildKit image: `--validate-only` + `--emit-project` in the builder, non-root `sunrise` user (`10001:10001`) on a slim Debian runtime.
- `.dockerignore` — keeps git metadata, caches, secrets, game files, and WASM out of the build context.
- `docker-compose.yml` — non-root runtime service with `/data` persisted and `/opt/sunrise/resources` mounted read-only.

## 5-minute Paper -> Sunrise switch

1. **Download and verify the CLI (0:00–0:30).** Grab the `sunrise-plugin` Linux archive from the [v0.9.1 release](https://github.com/darkliro/sunrise-sdk-bridge/releases/tag/v0.9.1) and its `SHA256SUMS.txt`, then verify before copying it onto `PATH`:

   ```sh
   curl -fsSL -O https://github.com/darkliro/sunrise-sdk-bridge/releases/download/v0.9.1/sunrise-plugin-v0.9.1-x86_64-unknown-linux-gnu.tar.gz
   curl -fsSL -O https://github.com/darkliro/sunrise-sdk-bridge/releases/download/v0.9.1/SHA256SUMS.txt
   grep 'x86_64-unknown-linux-gnu.tar.gz' SHA256SUMS.txt | sha256sum -c -
   tar -xzf sunrise-plugin-v0.9.1-x86_64-unknown-linux-gnu.tar.gz -C /usr/local/bin sunrise-plugin
   chmod +x /usr/local/bin/sunrise-plugin
   sunrise-plugin doctor
   ```

2. **Stage the migration (0:30–2:15).** Keep the Paper server directory untouched and render the Sunrise folder:

   ```sh
   sunrise-plugin migrate /srv/paper --out /srv/sunrise --accept-unmapped-plugins
   ```

   Migration writes migrated worlds, runtime `server.toml`, `sunrise-server.toml`, imported plugin stores, ledger, and backups without modifying the Paper source files.

3. **Review and validate the bundle manifest (2:15–3:00).** Copy this template's manifest next to your server, replace `security.signers` with your trusted `ed25519:` signer key IDs, and update plugin pins/hashes as needed:

   ```sh
   cp sunrise-server.toml /srv/sunrise/sunrise-server.toml
   sunrise-plugin server-build /srv/sunrise/sunrise-server.toml --validate-only
   sunrise-plugin server-build /srv/sunrise/sunrise-server.toml --plan --relock
   ```

4. **Build remotely — no local Rust (3:00–4:00).** Commit `sunrise-server.toml`, the workflow, and the Dockerfile to your ops repository, then trigger the workflow or build the image:

   ```sh
   # GitHub Actions: call the reusable workflow from a caller workflow (or copy it to .github/workflows/).
   docker compose build
   ```

   The workflow verifies the CLI archive SHA-256, validates the strict manifest (unknown keys, range versions, WASM, and weak security policy fail closed), emits the project with `--emit-project`, builds `sunrise-server` natively with `--locked`, writes `SHA256SUMS` + `sunrise-server.manifest.json`, and attests `sunrise-server-x86_64-unknown-linux-gnu.tar.gz`. `sunrise-panel` is included automatically when the emitted build produces it.

5. **Deploy and verify (4:00–4:45).** Owner-supplied game files never come from the image; mount them read-only at `/opt/sunrise/resources`:

   ```sh
   mkdir -p /srv/sunrise/data /srv/sunrise/resources
   docker compose up -d
   docker compose logs -f sunrise-server
   ```

   Or run the verified release bundle directly on the admin host:

   ```sh
   tar -xzf sunrise-server-x86_64-unknown-linux-gnu.tar.gz -C /srv/sunrise/dist
   (cd /srv/sunrise/dist && sha256sum -c SHA256SUMS)
   /srv/sunrise/dist/bin/sunrise-server --dir /srv/sunrise run
   ```

   Start the panel with `/srv/sunrise/dist/bin/sunrise-panel` or `sunrise-server --dir /srv/sunrise panel`, confirm zero quarantined plugins, then cut DNS/port forwarding over to Sunrise. Runtime `server.toml` stays in `/data`; never bake secrets into image layers.

## Notes

- `sunrise-server.toml` in this template uses real release hashes for bridge `0.9.1` and `sunrise-perms` `0.1.0`; refresh them from each release's `SHA256SUMS.txt` / catalog when you bump pins.
- `security.signers` is the only placeholder value to replace before production.
- Defaults follow the security policy: `allow_wasm = false`, `require_signatures = true`, `require_sha256 = true`, and panel binds to loopback/tailnet only unless `allow_public = true` is explicitly acknowledged.
