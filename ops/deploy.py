"""Trusted host-side puller. Never execute scripts from the fetched tree."""
import os
from pathlib import Path
import subprocess
import tempfile
from check import check

REPO = 'https://github.com/SomewhatJustin/JSRTV.git'
PUBLIC = Path('public')
CURRENT = PUBLIC / 'current'


def git(*args):
    return subprocess.check_output(['git', '--git-dir=deploy.git', *args], timeout=45)


def switch(target):
    link = PUBLIC / '.next'
    link.unlink(missing_ok=True)
    link.symlink_to(target)
    link.replace(CURRENT)


def deploy():
    git('fetch', '-q', '--no-tags', REPO, 'refs/heads/production:refs/heads/production')
    sha = git('rev-parse', 'refs/heads/production').decode().strip()
    old = CURRENT.readlink()
    target = Path('releases') / sha
    if old == target:
        return
    dest = PUBLIC / target
    if not dest.exists():
        with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
            root = Path(tmp)
            root.chmod(0o755)
            for entry in git('ls-tree', '-rz', sha + ':site').split(b'\0'):
                if not entry:
                    continue
                meta, name = entry.split(b'\t', 1)
                mode, kind, oid = meta.split()
                path = Path(os.fsdecode(name))
                if (kind != b'blob' or mode not in (b'100644', b'100755') or
                        path.is_absolute() or any(p.startswith('.') for p in path.parts)):
                    raise ValueError(path)
                file = root / path
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_bytes(git('cat-file', 'blob', oid.decode()))
            check(root)
            (root / 'revision.txt').write_text(sha + '\n')
            root.rename(dest)
    switch(target)
    try:
        for path, file in [('/', 'index.html'), ('/about/', 'about/index.html'),
                           ('/schedule/', 'schedule/index.html'), ('/schedule.js', 'schedule.js'),
                           ('/watch.js', 'watch.js'), ('/style.css', 'style.css'), ('/revision.txt', 'revision.txt')]:
            body = subprocess.check_output(['curl', '-fsS', '--max-time', '5', '--resolve',
                'jsrtv.org:443:' + os.environ['SITE_IP'], 'https://jsrtv.org' + path])
            if body != (dest / file).read_bytes():
                raise RuntimeError('HTTPS mismatch: ' + path)
    except BaseException:
        switch(old)
        raise
    print('Published and verified', sha)


if __name__ == '__main__':
    deploy()
