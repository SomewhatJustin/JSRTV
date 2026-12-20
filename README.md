# JSR TV

One shared live broadcast from Austin’s over-the-air stations. [Watch live](https://jsrtv.org/) · [Schedule](https://jsrtv.org/schedule/) · [About](https://jsrtv.org/about/). The live service runs on the edge host. Do not run a second encoder against the same tuner while production is active.

## Run locally

Use stable Rust (edition 2024), Cargo, Python 3, curl, and FFmpeg with libx264, AAC and the HLS muxer. Connect to the HDHomeRun’s network. From the repo root, run

```sh
cargo test --workspace --locked
python3 ops/check.py site
cargo run --locked --release
```

- [Watch live](http://127.0.0.1:8787/) starts muted for mobile autoplay. Use the player controls for sound, captions when available, and full screen.
- [Schedule](http://127.0.0.1:8787/schedule/) shows projected JSR TV tune-in times for today and tomorrow, in Central time. When joining late it also shows the original start.
- [Control room](http://127.0.0.1:8787/control/) is available on the server computer only. Select a station, apply, and confirm to interrupt the schedule. Choose **Automatic** to resume. The selection and active game survive restarts.
- [About](http://127.0.0.1:8787/about/) explains JSR Broadcasting’s mission.

To watch from a phone on the same trusted home Wi-Fi, start the server with the Mac’s private interface address instead of plain `cargo run --locked --release`. For example, on a Mac using en0

```sh
JSRTV_LAN="$(ipconfig getifaddr en0)" cargo run --locked --release
```

Open `http://<LAN-IP>:8787/` on the phone. It allows read-only viewing by devices on the same subnet over HTTP. No login is required. The operator page and API stay on loopback. To change the port or select the tuner by hostname/IP, set `PORT` or `HDHOMERUN_HOST` (default `hdhomerun.local`, no scheme or port). Keep the computer awake and connected. Restart after changing files. Ctrl+C stops a foreground server and releases the tuner.

## Broadcast and schedule

| Station | Channel | Network |
| --- | --- | --- |
| KTBC | 7.1 | FOX |
| KVUE | 24.1 | ABC |
| KXAN | 36.1 | NBC |
| KEYE | 42.1 | CBS |

The server opens **tuner 1 only** and verifies the resource in the HDHomeRun response. It never requests automatic allocation or force-unlocks a tuner. Tuner 0 is free for personal use. Use tuner 0 explicitly in personal clients that support it, or let an auto-allocating client use the free tuner while JSR TV is running. The HTTP reservation lasts for the connection. Another app could claim tuner 1 during startup or retuning. If busy, JSR TV retries without displacing that client.

One curl input feeds a single FFmpeg encoder, independent of viewer count. A short rolling HLS buffer stays in memory. A station change takes about 7–10 seconds. Safari uses native HLS. Other supported browsers load hls.js 1.7.5 from `vendor/` (browser only; see `vendor/hls.LICENSE`). Guide data, score matches, the current game, overrides and tie-breaking seed are saved under `.runtime/`, outside `site/`. Video is never written there.

Austin station pages on On TV Tonight establish local carriage. Series-wide pages can collapse distinct regional matchups. ESPN supplies game state, records and spreads. Missing scores never remove an otherwise eligible game. The local guide normally refreshes every 40 minutes. Failed pages retry sooner with cached listings retained. Scoreboards refresh about every 45 seconds around games and every 15 minutes otherwise. These third-party sources can change or go offline.

1. Football comes first, then MLB, NBA, Olympic-style sports (including volleyball), then other sports. Studio shows are filtered. ABC fills gaps.
2. Within a tier, favor the Texas Longhorns, then Dallas Cowboys, then the NFL over college football. Prefer strong, competitive teams by average win percentage minus one quarter of the gap. If comparable, use a closer spread as the next tiebreaker. A seeded random draw keeps remaining ties consistent between the plan and the live choice.
3. Compare overlapping starts within 15 minutes to accommodate separate kickoff listings. Once a game is selected, later starts cannot interrupt it. For matched games, require a confirmed final, cancellation or postponement. Allow one minute for broadcast lag after a final. If the scoreboard loses an event, query its individual summary and hold the station if updates are still missing. The control room can override a stuck feed.
4. Without an event match, allow 20 extra minutes for a recognized league or named matchup. Other untimed coverage uses its guide end. The projected schedule uses listed ends and changes as results arrive. A broadcaster can always change the program on its own channel.

## Checks and public deployment

`cargo test --workspace --locked` exercises the scheduler and mock receiver with real FFmpeg. The static tree check runs separately. To check the live setup, open two viewers, confirm only tuner 1 is in use at the HDHomeRun’s `/status.json`, switch stations from the control room and restore Automatic. Check `/api/live` for the current choice, stream status, planned games and guide freshness.

Caddy serves the static release and proxies only viewer GET and HEAD requests for `/api/live`, `/hls.min.js`, the HLS playlist and video segments. The Rust container has no published TCP ports. Caddy mounts only the viewer socket directory. The operator socket stays in the host's private runtime directory. To open the production [control room](http://127.0.0.1:8787/control/), forward it from an authorized computer (replace the host and account as appropriate).

```sh
ssh -NT -o ExitOnForwardFailure=yes -L 127.0.0.1:8787:/home/USER/apps/jsrtv-edge/runtime/control.sock USER@HOST
```

The operator socket expects the browser at localhost or 127.0.0.1 on port 8787. For an optional LAN preview, set `JSRTV_VIEWER_ALIAS` to the preview computer's private IP and port in the host's Compose environment and forward only `runtime/viewer/watch.sock` on that address.

### Host installation

The host runs separately reviewed server code. In the existing edge directory, install `ops/Caddyfile` and `ops/compose.yaml`. The Compose `.env` needs `SITE_IP` for the Caddy bind address and `HDHOMERUN_HOST` for the tuner. Keep deployment settings outside the repository. Create a mode 0700 `runtime` directory owned by UID 1000, with a traversable `runtime/viewer` subdirectory. Put the reviewed `server/control/`, `site/`, `vendor/`, `src/`, `media/`, `scheduler/`, `Cargo.toml`, `Cargo.lock` and `ops/Dockerfile*` in `backend/`, preserving relative paths. Run `docker compose build broadcast` and `docker compose up -d`. For subsequent backend updates, rebuild and replace just `broadcast` between games. Check `docker compose ps` and `docker compose logs --tail=30 broadcast`. Changes to server code and dependencies require this separate installation. Do not put private settings, operator scripts or state in the published site tree.

Every push to `main` runs GitHub Actions. The latest validated commit advances `production` by fast-forward. The server checks that branch every 30 seconds, stages regular files from `site/`, switches Caddy's `current` symlink atomically, and verifies HTTPS locally. A failed local probe switches back; Actions independently checks the public revision, homepage, About page, schedule, scripts, artwork, and CSS. A public probe failure is reported, not automatically rolled back. Revert the bad commit on `main` to redeploy. Avoid force pushes and never edit `production` directly.

The host runs reviewed copies of `ops/check.py` and `ops/deploy.py`, not code fetched from the site. Changes to host tooling require separate review and installation. The systemd user timer requires lingering. Its working directory contains a bare `deploy.git`, `deploy.env` with `SITE_IP` set to the Caddy bind address, and `public/current` pointing at a release under `public/releases`. Caddy mounts `public` read-only and serves `/srv/current`. No SSH secrets or self-hosted Actions runner are needed.

Check `systemctl --user list-timers jsrtv-deploy.timer` and `journalctl --user -u jsrtv-deploy.service` on the server. The active commit is served at `/revision.txt`.
The scheduler pins `antenna-core` from the Antenna Sports repository. Update the revision in `scheduler/Cargo.toml` and regenerate Cargo.lock together after testing both applications. This crate owns station listings, ESPN reconciliation and game status; channel selection stays here.
