# NeoDesk OS Cloudflare R2 + Workers Update Server

Zero-egress-fee signed Arch/pacman binary repository for NeoDesk OS (`neodesk`, `wine-neodesk`, `win11-icon-theme-neodesk`, `neodesk-keyring`, and future custom OS packages) — **no custom domain required**.

## One-Time Cloudflare Setup (~2 minutes, 100% Free Tier)

1. Install Wrangler (`npm i -g wrangler`) and log in (`wrangler login`).
2. Create the R2 bucket:
   ```bash
   wrangler r2 bucket create neodesk-updates
   ```
3. Deploy the edge Worker (serves `https://neodesk-updates.<your-subdomain>.workers.dev`):
   ```bash
   cd packaging/repo/cloudflare-worker
   wrangler deploy
   ```
4. Create an R2 API Token (Object Read & Write scoped to `neodesk-updates`) and add these GitHub Actions secrets:
   - `CLOUDFLARE_ACCOUNT_ID`
   - `R2_ACCESS_KEY_ID`
   - `R2_SECRET_ACCESS_KEY`
   - `NEODESK_GPG_PRIVATE_KEY` (required Ed25519 armored signing key for mandatory `SigLevel = Required DatabaseRequired`, signing every package, `neodesk.db.sig`, and `neodesk.files.sig` inside an isolated CI signing job)
   - `NEODESK_PQ_SIGNING_KEY` (optional NIST FIPS 204 ML-DSA-87 post-quantum signing key for dual-signed release verification via `neodesk-keyring`)
   - `NEODESK_REPO_URL` (e.g. `https://neodesk-updates.<your-subdomain>.workers.dev`)

## Security Guarantees

- **Mandatory Cryptographic Verification:** `/etc/pacman.conf` enforces `SigLevel = Required DatabaseRequired` backed by `neodesk-keyring` (Ed25519 PGP + ML-DSA-87).
- **Fail-Closed Immutability:** Published package artifacts on R2 are immutable; metadata databases (`neodesk.db`, `neodesk.files`) are atomically signed and published only after full artifact verification.

## How NeoDesk OS Consumes Updates Automatically

- Every installed NeoDesk OS machine includes `/etc/pacman.d/neodesk-mirrorlist` pointing at the Worker URL under `[neodesk]` in `/etc/pacman.conf` (completely invisible to end users).
- **Settings → System Updates** and **App Store → Updates** provide a single 1-click **Install All Updates** button updating NeoDesk custom packages, Arch security/system updates, Flatpak apps, firmware, and Windows/Office runtimes together.
