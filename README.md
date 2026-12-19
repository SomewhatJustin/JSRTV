# JSR TV

[Watch live](https://jsrtv.org/) · [About JSR Broadcasting](https://jsrtv.org/about/)

Edit `site/`. Preview with `python3 -m http.server --directory site 8000` and check with `python3 ops/check.py site`.

Every push to `main` runs GitHub Actions. The latest validated commit advances `production` by fast-forward. The server checks that branch every 30 seconds, stages regular files from `site/`, switches Caddy's `current` symlink atomically, and verifies HTTPS locally. A failed local probe switches back; Actions independently checks the public revision, homepage, About page, and CSS. A public probe failure is reported, not automatically rolled back. Revert the bad commit on `main` to redeploy. Avoid force pushes and never edit `production` directly.

The host runs reviewed copies of `ops/check.py` and `ops/deploy.py`, not code fetched from the site. Changes to host tooling require separate review and installation. The systemd user timer requires lingering. Its working directory contains a bare `deploy.git`, `deploy.env` with `SITE_IP` set to the Caddy bind address, and `public/current` pointing at a release under `public/releases`. Caddy mounts `public` read-only and serves `/srv/current`. No SSH secrets or self-hosted Actions runner are needed.

Check `systemctl --user list-timers jsrtv-deploy.timer` and `journalctl --user -u jsrtv-deploy.service` on the server. The active commit is served at `/revision.txt`.
