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
    def __init__(self, env, *, ready=True):
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 32, 100, 900, 576))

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
            for case in ['removed', 'replacement', 'subscription', 'saved',
                         'saved-after-unsubscribe', 'saved-move', 'saved-wheel']:
                with tempfile.TemporaryDirectory() as directory:
                    ok = check(case, Path(directory), 'http://127.0.0.1:%d' % server.server_port)
                    print(case, 'PASS' if ok else 'FAIL', flush=True)
                    passed = passed and ok
        finally:
            server.shutdown()
    sys.exit(0 if passed else 1)
