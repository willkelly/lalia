"""Warm SQLite scan yardstick. Pass the absolute path to libsqlcipher.so."""

import _sqlite3
import ctypes as c
from pathlib import Path
import secrets
import statistics
import sys
import tempfile
import time


def scan(library, page_size, hmac):
    lib = c.CDLL(library)
    lib.sqlite3_errmsg.restype = c.c_char_p
    lib.sqlite3_column_text.restype = c.c_char_p
    lib.sqlite3_libversion.restype = c.c_char_p
    db = c.c_void_p()

    def check(rc):
        if rc:
            raise RuntimeError(lib.sqlite3_errmsg(db).decode())

    def query(sql):
        stmt = c.c_void_p()
        check(lib.sqlite3_prepare_v2(db, sql.encode(), -1, c.byref(stmt), None))
        try:
            rc = lib.sqlite3_step(stmt)
            if rc == 100:  # SQLITE_ROW
                result = lib.sqlite3_column_text(stmt, 0).decode()
                if lib.sqlite3_step(stmt) != 101:
                    raise RuntimeError("Expected a single result")
                return result
            if rc != 101:  # SQLITE_DONE
                check(rc)
        finally:
            check(lib.sqlite3_finalize(stmt))

    def misses():
        current, high = c.c_int(), c.c_int()
        # SQLITE_DBSTATUS_CACHE_MISS, reset after each measurement.
        check(lib.sqlite3_db_status(db, 8, c.byref(current), c.byref(high), 1))
        return current.value

    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "synthetic.db"
        key = secrets.token_hex(32)

        def connect():
            check(lib.sqlite3_open(str(path).encode(), c.byref(db)))
            if hmac:
                query(f"PRAGMA key=\"x'{key}'\"")
                query(f"PRAGMA cipher_page_size={page_size}")
                query(f"PRAGMA cipher_hmac_algorithm={hmac}")
                if (query("PRAGMA cipher_hmac_algorithm") != hmac
                        or query("PRAGMA cipher_use_hmac") != "1"
                        or query("PRAGMA cipher_page_size") != str(page_size)):
                    raise RuntimeError("Unexpected cipher settings")
            query("PRAGMA mmap_size=0")

        connect()
        try:
            query("""CREATE TABLE messages AS
                     WITH RECURSIVE ids(id) AS (
                         SELECT 1 UNION ALL SELECT id+1 FROM ids WHERE id<1000000
                     ) SELECT randomblob(540) AS payload FROM ids""")
        finally:
            check(lib.sqlite3_close(db))
        connect()
        try:
            version = query("PRAGMA cipher_version") if hmac else lib.sqlite3_libversion().decode()
            if query("PRAGMA page_size") != str(page_size):
                raise RuntimeError("Unexpected physical page size")
            samples = []
            for _ in range(3):
                misses()
                start = time.perf_counter()
                total = query("SELECT sum(length(payload)) FROM messages")
                samples.append(time.perf_counter() - start)
                pages = misses()
                if total != "540000000" or not pages:
                    raise RuntimeError("Incomplete scan")
            print(version, page_size, hmac or "plain", path.stat().st_size, "bytes",
                  pages, "misses", [round(t, 4) for t in samples],
                  "median", round(statistics.median(samples), 4), flush=True)
        finally:
            check(lib.sqlite3_close(db))


if __name__ == "__main__":
    scan(_sqlite3.__file__, 4096, None)
    for size in (4096, 16384):
        for algorithm in ("HMAC_SHA512", "HMAC_SHA256"):
            scan(sys.argv[1], size, algorithm)
