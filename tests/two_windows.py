"""macOS/Linux. Run with python3 tests/two_windows.py [path/to/diurnal].
Checks two live readers against temporary SQLite libraries, using only a loopback
publisher. Reports failure if a stale row crashes the reader or changes another item.
"""
import fcntl
import os
from pathlib import Path
import pty
import select
import signal
import sqlite3
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

BINARY = (Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[1] / 'target/release/diurnal').resolve()


class Feed(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == '/article':
            self.send_response(200)
            self.send_header('Content-Type', 'text/html')
            self.end_headers()
            self.wfile.write(b'<article><p>Opening paragraph about pictures in the terminal.</p>'
                             b'<div class="ad-slot"><img src="/banner.gif"></div>'
                             b'<img src="/anim.gif"><noscript><img class="ad-unit" src="/offer.gif"></noscript>'
                             b'<img style="width:1px!important" src="/invisible.gif">'
                             b'<div class="hidden"><img src="/hidden.gif"></div>'
                             b'<div class="author-bio"><img src="/portrait.gif"></div>'
                             b'<div class="more-stories"><a href="/teaser"><img src="/other.gif"></a></div>'
                             + b'<p>Reading a long story with enough text to scroll to the end.</p>' * 50
                             + b'<p>Conclusion of this article about pictures.</p></article>')
            return
        if self.path.endswith('.gif'):
            self.server.media.append(self.path)
            self.send_response(200)
            self.send_header('Content-Type', 'image/gif')
            self.end_headers()
            # A red pixel, then a green one, at 100 ms per frame on repeat.
            canvas = '04000300' if self.path == '/small.gif' else '01000100'
            self.wfile.write(bytes.fromhex(
                f'474946383961{canvas}800000ff000000ff00 21ff0b4e45545343415045322e300301000000'
                '21f904000a000000 2c000000000100010000 0202440100'
                '21f904000a000000 2c000000000100010000 02024c0100 3b'))
            return
        self.send_response(200)
        self.send_header('Content-Type', 'application/rss+xml')
        self.end_headers()
        self.wfile.write(b'<rss version="2.0"><channel><title>Review</title>'
                         b'<link>http://localhost/</link><description>Test</description>'
                         b'<item><guid>new</guid><title>Fresh update</title>'
                         b'<description>Unexpected different story.</description>'
                         b'</item></channel></rss>')

    def log_message(self, *args):
        pass


class Reader:
    def __init__(self, env, *, ready=True, rows=32):
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', rows, 100, 900, 18 * rows))

        def session():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        self.child = subprocess.Popen([BINARY], env=env, preexec_fn=session,
                                      stdin=slave, stdout=slave, stderr=slave)
        os.close(slave)
        self.pending = bytearray()
        if ready:
            self.expect(b'Headline')

    def send(self, keys, timeout=.15):
        if keys and self.child.poll() is None:
            os.write(self.master, keys)
        data = bytearray()
        while select.select([self.master], [], [], timeout)[0]:
            try:
                chunk = os.read(self.master, 65536)
            except OSError:
                break
            if not chunk:
                break
            data.extend(chunk)
        return data

    def expect(self, text, keys=b''):
        data, self.pending = self.pending, bytearray()
        deadline = time.monotonic() + 5
        if keys:
            os.write(self.master, keys)
        while text not in data:
            assert time.monotonic() < deadline, (text, data[-300:])
            if select.select([self.master], [], [], .1)[0]:
                chunk = os.read(self.master, 65536)
                assert chunk, (text, data[-300:])
                data.extend(chunk)
        end = data.index(text) + len(text)
        self.pending = data[end:]
        return data[:end]

    def close(self):
        self.send(b'q')
        try:
            self.child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.child.kill()
            self.child.wait()
        os.close(self.master)


def check(case, root, url):
    env = dict(HOME=str(root), PATH='/usr/bin:/bin', TERM='xterm-256color',
               XDG_DATA_HOME=str(root / 'data'), XDG_CONFIG_HOME=str(root / 'config'),
               XDG_CACHE_HOME=str(root / 'cache'))
    config = root / 'config/diurnal/config.toml'
    config.parent.mkdir(parents=True)
    config.write_text('image_protocol = "halfblocks"\nsaved_reminder = 2\n')
    subprocess.run([BINARY, '--refresh-only'], env=env, check=True, stdout=subprocess.PIPE)
    db = sqlite3.connect(root / 'data/diurnal/diurnal.sqlite3')
    db.executemany('insert into feeds(id,url,title,next_fetch) values(?,?,?,9999999999)',
                   [(1, url + '/feed', 'Old feed'), (2, url + '/other', 'Other feed')])
    db.execute("insert into outlines(parent,feed,title) values(0,1,'Old feed')")
    if case == 'saved-after-unsubscribe':
        db.execute("insert into outlines(parent,feed,title) values(0,2,'Other feed')")
    db.executemany("""insert into articles(feed,uid,title,author,published,snippet,excerpt)
        values(1,?,?,'Test',?,'Text','Text')""",
                   ((str(i), 'Headline %04d' % i, 1500000000 - i) for i in range(501)))
    db.commit()
    def wait_for(query, expected):
        deadline = time.monotonic() + 5
        while db.execute(query).fetchall() != expected:
            assert time.monotonic() < deadline, (query, db.execute(query).fetchall())
            time.sleep(.02)

    a = Reader(env)
    b = Reader(env)
    try:
        if a.child.poll() is not None or b.child.poll() is not None:
            raise RuntimeError('Two live windows required for this specific test')
        if case in ('saved-move', 'saved-wheel'):
            a.send(b's\tj\rs')
            a.send(b'r')
            wait_for("select count(*) from articles where title='Fresh update'", [(1,)])
            # Both paths leave an unstarred row and reveal the deferred refresh.
            keys = b'Jk' if case == 'saved-move' else b'\x1b[<64;3;5M'
            a.expect(b'Fresh update', keys)
            return True
        if case == 'saved-after-unsubscribe':
            a.expect(b'Feed text only', b'\r')
            b.send(b'\tjjdy')
            wait_for('select feed from outlines', [(2,)])
            # A refresh drops the open story from the deferred snapshot.
            a.send(b'r')
            wait_for('select count(*) from articles where feed=2', [(1,)])
            a.send(b's')
            wait_for('select uid from articles where saved_at is not null', [('0',)])
            a.send(b'\x1b')
            a.expect(b'Headline', b'\tj\r')
            a.expect(b'Feed text only', b'\r')
            return a.child.poll() is None
        if case == 'saved':
            stars = 'select uid,unread from articles where saved_at is not null order by saved_at'
            a.expect(b'Unsave', b's')
            wait_for(stars, [('0', 1)])
            a.expect(b'Feed text only', b'j\r')
            a.expect('★'.encode(), b's')
            wait_for(stars, [('0', 1), ('1', 0)])
            a.send(b'\x1b')
            a.expect(b'Review oldest', b'\tj\r')
            a.send(b'\x1b')
            a.send(b'\tk\r')
            a.send(b'jjs')
            wait_for(stars, [('0', 1), ('1', 0), ('2', 1)])
            assert b'Review oldest' not in a.send(b'\tj\r')
            b.close()
            b = Reader(env)
            b.expect(b'Review oldest', b'\tj\r')
            # Esc must clear the unstarred row before the worker can reply.
            # When it does, the reminder for the two remaining stars returns.
            db.execute('begin immediate')
            try:
                assert b'Review oldest' in b.send(b's\x1b', timeout=.3)
            finally:
                db.rollback()
            wait_for(stars, [('0', 1), ('1', 0)])
            original = db.execute('select uid,saved_at from articles where saved_at is not null order by uid').fetchall()
            b.send(b'os')
            wait_for(stars, [('1', 0)])
            # A held key must never strip stars from successive rows.
            b.send(b's' * 15)
            wait_for('select uid,saved_at from articles where saved_at is not null order by uid', original)
            b.send(b'sj')
            wait_for(stars, [('1', 0)])
            return True
        if case == 'folder-typeahead':
            db.execute('begin immediate')
            try:
                a.send(b'\tcBooks\rcEssays\ra')
            finally:
                db.rollback()
            a.expect(b'Add to', b'')
            a.send((url + '/other').encode() + b'\r')
            wait_for('''select p.title, c.title from outlines f join outlines c on f.parent=c.id
                        join outlines p on c.parent=p.id where f.feed=2''', [('Books', 'Essays')])
            # Deletion should select the moved feed. Creating another folder
            # from there targets Books, even on an immediate follow-up key.
            a.send(b'dycNotes\r')
            wait_for('''select p.title from outlines c join outlines p on c.parent=p.id
                        where c.title='Notes' ''', [('Books',)])
            a.send(b'cNews\rcSports\r')
            wait_for("select count(*) from outlines where title='Sports'", [(1,)])
            a.send(b'k')
            # Select Books first, then try creating a sibling with a duplicate name.
            a.expect(b'Folder already exists here', b'\x1b[HjjjcNotes\rcOther\r')
            a.send(b'2\r')
            wait_for("""select p.title from outlines c join outlines p on c.parent=p.id
                        where c.title='Notes2'""", [('Books',)])
            assert not db.execute("select id from outlines where title='NotescOther'").fetchall()
            return True
        if case == 'folders':
            names = 'select title from outlines where feed is null order by id'
            a.send(b'\tcBooks\r')
            wait_for(names, [('Books',)])
            a.send(b'R\x15Reading\r')
            wait_for(names, [('Reading',)])
            a.send(b'cEssays\r')
            wait_for(names, [('Reading',), ('Essays',)])
            a.send(b'dn')
            wait_for(names, [('Reading',), ('Essays',)])
            a.send(b'a' + (url + '/other').encode() + b'\r')
            membership = 'select folder.title from outlines feed join outlines folder on feed.parent=folder.id where feed.feed=2'
            wait_for(membership, [('Essays',)])
            b.close()
            b = Reader(env)
            # Leave an Add prompt open in Essays while A deletes it.
            b.send(b'\tjjj\rja')
            a.send(b'dy')
            wait_for(membership, [('Reading',)])
            b.expect(b'no longer exists', (url + '/stale').encode() + b'\r')
            wait_for(names, [('Reading',)])
            return db.execute('select count(*) from outlines where feed is not null').fetchone() == (2,)
        if case == 'subscription':
            a.expect(b'Remove feed', b'\tjjd')
            b.send(b'\tjjdy')
            wait_for('select feed from outlines', [])
            b.send(b'a' + (url + '/other').encode() + b'\r')
            membership = 'select feed from outlines'
            wait_for(membership, [(2,)])
            a.expect(b'already removed', b'y')
            return db.execute(membership).fetchall() == [(2,)] and a.child.poll() is None
        a.expect(b'0500', b'\x1b[F')
        b.send(b'my')
        wait_for('select count(*) from articles where unread=1', [(0,)])
        b.close()
        b = None
        assert db.execute('select count(*) from articles').fetchone() == (500,)
        if case == 'replacement':
            result = subprocess.run([BINARY, '--refresh-only'], env=env, capture_output=True, timeout=5)
            result.check_returncode()
            saved = "select unread from articles where title='Fresh update'"
            assert db.execute(saved).fetchone() == (1,)
        output = a.expect(b'no longer in your library', b'\r')
        if case == 'replacement':
            return db.execute(saved).fetchone() == (1,) and b'Unexpected different story' not in output
        return True
    finally:
        a.close()
        if b is not None:
            b.close()
        db.close()


def animation(root, server, protocol, enabled, same_size=False):
    url = 'http://127.0.0.1:%d' % server.server_port
    env = dict(PATH='/usr/bin:/bin', TERM='xterm-256color', HOME=str(root))
    config = root / '.config/diurnal/config.toml'
    config.parent.mkdir(parents=True)
    config.write_text(f'image_protocol = "{protocol}"\nanimate_gifs = {str(enabled).lower()}\n')
    subprocess.run([BINARY, '--refresh-only'], env=env, check=True, stdout=subprocess.PIPE)
    db = sqlite3.connect(root / '.local/share/diurnal/diurnal.sqlite3')
    db.execute("insert into feeds(id,url,title,next_fetch) values(1,?,'Test',9999999999)", (url + '/feed',))
    db.execute("insert into local_permissions values (1)")
    db.execute("insert into outlines(parent,feed,title) values(0,1,'Test')")
    db.execute("""insert into articles(feed,uid,title,author,published,snippet,excerpt,link,thumb)
        values(1,'1','Headline','Test',1500000000,'Preview','Preview',?,?)""",
               (url + '/article', url + '/anim.gif'))
    if same_size:
        # Six lines of text leave a 16 x 6 preview, exactly the thumbnail size.
        db.execute('update articles set excerpt=?, thumb=?, lead=?',
                   ('one ' * 124, url + '/small.gif', url + '/small.gif'))
    db.commit()
    db.close()
    server.media = []
    red, green = {
        'kitty': (b'/wAA/w==', b'AP8A/w=='),
        'sixel': (b';2;100;0;0', b';2;0;100;0'),
        'halfblocks': (b';2;255;0;0', b';2;0;255;0'),
    }[protocol]
    reader = Reader(env, rows=20 if same_size else 32)

    def still():
        # Bound reading time even if a regression keeps transmitting frames.
        data, reader.pending = reader.pending, bytearray()
        until = time.monotonic() + .4
        while time.monotonic() < until:
            if select.select([reader.master], [], [], .05)[0]:
                data.extend(os.read(reader.master, 65536))
        assert green not in data, 'offscreen or disabled GIF still playing'

    try:
        if same_size:
            # Sixel may send the 144px-wide image in horizontal bands.
            size = b'c=16,r=6,' if protocol == 'kitty' else b'q"1;1;144;'
            reader.expect(size)
            still()
            reader.expect(size, b'\r')
            # Require new frame transfers, not just more bands of the first.
            reader.expect(b'\x1b[?2026l')
            reader.expect(size)
            assert server.media == ['/small.gif'], server.media
            return
        reader.expect(red)
        still()
        reader.expect(b'Read more', b'\r')
        reader.expect(red, b'f')
        if enabled and protocol != 'halfblocks':
            reader.expect(green)
            reader.expect(red)
        else:
            still()
        reader.expect(b'Conclusion', b'\x1b[F')
        still()
        assert server.media == ['/anim.gif'], server.media
    finally:
        reader.close()


def startup(root, late):
    env = dict(PATH='/usr/bin:/bin', TERM='xterm-256color',
               XDG_DATA_HOME=str(root / 'data'), XDG_CONFIG_HOME=str(root / 'config'),
               XDG_CACHE_HOME=str(root / 'cache'))
    subprocess.run([BINARY, '--refresh-only'], env=env, check=True, stdout=subprocess.PIPE)
    reader = Reader(env, ready=False)
    try:
        reader.expect(b'\x1b[c')
        reply = b'\x1b_Gi=31,e=T,U=1;OK\x1b\\\x1b[6;18;9t\x1b[?62;4;22c'
        if late:
            reader.expect(b'Welcome to Diurnal')
            screen = reader.expect(b'HOME is unset', reply + b'i~/feeds.opml\r')
            assert b'Gi=31' not in screen
            reader.expect(b'Help', b'\x1b')
            output = reader.expect(b'\x1b[?1000l', b'q')
        else:
            os.write(reader.master, b'q' + reply[:10])
            output = reader.expect(b'\x1b[?1000l', reply[10:])
        output += reader.send(b"")
        assert reader.child.wait(timeout=5) == 0
        assert b'\x1b[?2004l' in output and b'\x1b[?1000l' in output
    finally:
        reader.close()


def terminal_reports(root):
    env = dict(PATH='/usr/bin:/bin', TERM='xterm-256color', HOME=str(root))
    subprocess.run([BINARY, '--refresh-only'], env=env, check=True, stdout=subprocess.PIPE)
    reader = Reader(env, ready=False)
    try:
        reader.expect(b'\x1b[c')
        os.write(reader.master, b'\x1b_Gi=31,')
        reader.expect(b'Kitty', b'e=T,U=1;OK\x07\x1b[6;18;9t\x1b[?62;4c\x1bOQ')
        for report in [b'\x1b[?2026;2$y', b'\x1b[?0u', b'\x1b_Gi=31,e=T,U=1;OK\x07']:
            reader.expect(b'Shortcuts', report + b'?')
            reader.expect(b'Newsfeed', b'?')
        fcntl.ioctl(reader.master, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
        os.kill(reader.child.pid, signal.SIGWINCH)
        screen = reader.expect(b'\x1b[16t')
        assert b'_Ga=q' not in screen
        reader.expect(b'\x1b[?1000l', b'\x1b[6;20;10t\x1b[?0u\x03')
        reader.send(b'')
        assert reader.child.wait(timeout=5) == 0
    finally:
        reader.close()


if __name__ == '__main__':
    for late in [False, True]:
        with tempfile.TemporaryDirectory() as directory:
            startup(Path(directory), late)
            print('late reply' if late else 'early key', 'PASS', flush=True)
    with tempfile.TemporaryDirectory() as directory:
        terminal_reports(Path(directory))
        print('terminal reports and resize PASS', flush=True)
    passed = True
    with HTTPServer(('127.0.0.1', 0), Feed) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for protocol, enabled in [('kitty', True), ('sixel', True), ('kitty', False), ('halfblocks', True)]:
                with tempfile.TemporaryDirectory() as directory:
                    animation(Path(directory), server, protocol, enabled)
                    print('GIF', protocol, 'enabled' if enabled else 'disabled', 'PASS', flush=True)
                if enabled and protocol != 'halfblocks':
                    with tempfile.TemporaryDirectory() as directory:
                        animation(Path(directory), server, protocol, enabled, same_size=True)
                        print('GIF', protocol, 'same-size preview PASS', flush=True)
            for case in ['removed', 'replacement', 'subscription', 'folders', 'folder-typeahead', 'saved',
                         'saved-after-unsubscribe', 'saved-move', 'saved-wheel']:
                with tempfile.TemporaryDirectory() as directory:
                    ok = check(case, Path(directory), 'http://127.0.0.1:%d' % server.server_port)
                    print(case, 'PASS' if ok else 'FAIL', flush=True)
                    passed = passed and ok
        finally:
            server.shutdown()
    sys.exit(0 if passed else 1)
