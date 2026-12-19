from pathlib import Path
import sys


def check(root):
    for item in root.rglob('*'):
        if item.is_symlink() or item.name.startswith('.'):
            raise ValueError(f'Unexpected site entry: {item}')
    if (root / 'revision.txt').exists():
        raise ValueError('revision.txt is generated during deployment')
    for name, required in {
        'index.html': ('<video', 'watch.js', 'about/', 'schedule/', 'style.css'),
        'schedule/index.html': ('Sports schedule', 'schedule.js', 'style.css'),
        'watch.js': ('/stream/live.m3u8',),
        'schedule.js': ('/api/live', 'America/Chicago'),
        'austin.svg': ('<svg',),
        'mark.svg': ('<svg',),
        'about/index.html': ('6000081526', 'JSR Broadcasting', 'nonprofit', 'style.css'),
        'style.css': ('{', '}'),
    }.items():
        text = (root / name).read_text(encoding='utf-8')
        for token in required:
            if token not in text:
                raise ValueError(f'{name} is missing {token}')


if __name__ == '__main__':
    check(Path(sys.argv[1]))
