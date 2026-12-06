"""Apply the gtasa-open-downgrader Patches_v2.1.zip (Steam R2 -> 1.0 US).

usage: downgrade.py ZIP GAME_DIR [--only path,...] [--dry-run] [--apply]
Outputs are written to temp files and MD5-verified before anything is
touched. Originals are moved to GAME_DIR/backups/<path>.
"""
import hashlib
import json
import os
import sys
import time
import zipfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import vcdiff  # noqa: E402


def md5(path):
    h = hashlib.md5()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 22), b""):
            h.update(chunk)
    return h.hexdigest()


def cleanup(staged):
    for _, _, tmp, _ in staged:
        if os.path.exists(tmp):
            os.remove(tmp)


def main():
    zpath, game = sys.argv[1], sys.argv[2]
    only = None
    if "--only" in sys.argv:
        only = set(sys.argv[sys.argv.index("--only") + 1].split(","))
    apply = "--apply" in sys.argv
    z = zipfile.ZipFile(zpath)
    man = json.loads(z.read("manifest.json"))
    staged = []
    for f in man["files"]:
        rel = f["path"]
        if only and rel not in only:
            continue
        src = os.path.join(game, rel)
        have = md5(src) if os.path.exists(src) else None
        if have == f["target_hash"]:
            print(f"[skip] {rel} already 1.0")
            continue
        if have not in [s["hash"] for s in f.get("sources", [])] + [f["source_hash"]]:
            print(f"[FAIL] {rel}: unexpected source md5 {have} (not a supported Steam R2 file)")
            cleanup(staged)
            return 1
        tmp = src + ".dg-new"
        t0 = time.time()
        if f["action"] == "copy":
            with z.open(f["payload"]) as fin, open(tmp, "wb") as fout:
                while chunk := fin.read(1 << 22):
                    fout.write(chunk)
        else:
            patch = z.read(f["sources"][[s["hash"] for s in f["sources"]].index(have)]["patch"])
            with open(tmp, "wb") as fout:
                vcdiff.decode(src, memoryview(patch), fout)
        got = md5(tmp)
        ok = got == f["target_hash"]
        print(f"[{'ok' if ok else 'BAD'}] {rel} ({time.time() - t0:.1f}s) md5 {got}", flush=True)
        if not ok:
            os.remove(tmp)
            cleanup(staged)
            return 1
        staged.append((rel, src, tmp, f["action"]))
    if not apply:
        for _, _, tmp, _ in staged:
            os.remove(tmp)
        print("verified (dry run, nothing changed)")
        return 0
    for rel, src, tmp, action in staged:
        bak = os.path.join(game, "backups", rel)
        os.makedirs(os.path.dirname(bak), exist_ok=True)
        if not os.path.exists(bak):
            os.replace(src, bak)
        if action == "copy":
            # 1.0 exe goes in as gta_sa.exe; also replace the Steam exe so a
            # normal Steam launch matches the downgraded data files.
            import shutil
            shutil.copyfile(tmp, os.path.join(game, "gta_sa.exe"))
        os.replace(tmp, src)
        print(f"[applied] {rel} (original in backups/{rel})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
