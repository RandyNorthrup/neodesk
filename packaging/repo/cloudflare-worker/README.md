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
   - `NEODESK_GPG_PRIVATE_KEY` (optional armored signing key for `SigLevel = Required DatabaseOptional`)
   - `NEODESK_REPO_URL` (e.g. `https://neodesk-updates.<your-subdomain>.workers.dev`)

## How NeoDesk OS Consumes Updates Automatically

- Every installed NeoDesk OS machine includes `/etc/pacman.d/neodesk-mirrorlist` pointing at the Worker URL under `[neodesk]` in `/etc/pacman.conf` (completely invisible to end users).
- **Settings → System Updates** and **App Store → Updates** provide a single 1-click **Install All Updates** button updating NeoDesk custom packages, Arch security/system updates, Flatpak apps, firmware, and Windows/Office runtimes together.
