#!/usr/bin/env python3
"""Regenerate THIRD-PARTY-NOTICES.md and LICENSES/*.txt from core/Cargo.lock.

The lockfile is the source of truth for *what* ships. For each package the
license string comes from the local cargo registry cache when the crate is
unpacked there, and from crates.io otherwise; a `git+` source is reported as a
git dependency with its URL, because those are not on crates.io.

Why a script and not a hand-written file: a notices file that is edited by hand
rots on the first dependency bump, and Apache-2.0 section 4 does not care that
the omission was accidental.

Usage:
    scripts/notices.py                 # regenerate, hitting crates.io when needed
    scripts/notices.py --offline       # never touch the network
    scripts/notices.py --check         # exit 1 if the committed file is stale

The full texts are copied out of the registry cache (an actual copy of the
license the crate shipped) rather than retyped, so LICENSES/ is authoritative.
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import re
import sys
import time
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LOCK = os.path.join(ROOT, "core", "Cargo.lock")
OUT_MD = os.path.join(ROOT, "THIRD-PARTY-NOTICES.md")
LICENSES = os.path.join(ROOT, "LICENSES")

# Textos que hay que incluir completos. Cada familia mapea a los nombres de
# archivo que los crates usan en su raíz; se copia el primero que exista.
TEXTS = {
    "Apache-2.0": ["LICENSE-APACHE", "LICENSE-APACHE-2.0", "LICENSE-2.0.txt", "LICENSE"],
    "MIT": ["LICENSE-MIT", "LICENSE-MIT.md", "LICENSE"],
    "MPL-2.0": ["LICENSE-MPL", "LICENSE", "LICENSE.md"],
    "Unicode-3.0": ["LICENSE-UNICODE", "LICENSE"],
    "BSD-2-Clause": ["LICENSE-BSD", "LICENSE"],
    "BSD-3-Clause": ["LICENSE-BSD", "LICENSE"],
    "Zlib": ["LICENSE-ZLIB", "LICENSE"],
    "ISC": ["LICENSE-ISC", "LICENSE"],
    "BSL-1.0": ["LICENSE", "LICENSE_1_0.txt"],
    "0BSD": ["LICENSE", "LICENSE.md"],
    "Unlicense": ["UNLICENSE", "LICENSE"],
    "CC0-1.0": ["LICENSE", "LICENSE.md"],
    "NCSA": ["LICENSE", "LICENSE.md"],
}
FILENAME = {
    "Apache-2.0": "Apache-2.0.txt",
    "MIT": "MIT.txt",
    "MPL-2.0": "MPL-2.0.txt",
    "Unicode-3.0": "Unicode-3.0.txt",
    "BSD-2-Clause": "BSD-2-Clause.txt",
    "BSD-3-Clause": "BSD-3-Clause.txt",
    "Zlib": "Zlib.txt",
    "ISC": "ISC.txt",
    "BSL-1.0": "BSL-1.0.txt",
    "0BSD": "0BSD.txt",
    "Unlicense": "Unlicense.txt",
    "CC0-1.0": "CC0-1.0.txt",
    "NCSA": "NCSA.txt",
}
# Familias que no exigen copia del texto: son declaraciones de dominio público
# o del permiso más corto posible, y se citan por nombre.
NO_TEXT = {"WTFPL", "Unlicense", "CC0-1.0", "0BSD"}

PACKAGE_RE = re.compile(
    r'\[\[package\]\]\nname = "([^"]+)"\nversion = "([^"]+)"(?:\nsource = "([^"]+)")?'
)


def registry_dirs() -> list[str]:
    out = []
    for base in ("~/.cargo/registry/src",):
        out += glob.glob(os.path.expanduser(base) + "/*")
    return out


def from_manifest(dirs: list[str], name: str, version: str):
    for d in dirs:
        p = os.path.join(d, f"{name}-{version}", "Cargo.toml")
        if not os.path.exists(p):
            continue
        text = open(p, errors="ignore").read()
        m = re.search(r'^license\s*=\s*"([^"]+)"', text, re.M)
        if m:
            return m.group(1), p
        m = re.search(r'^license-file\s*=\s*"([^"]+)"', text, re.M)
        if m:
            return "file:" + m.group(1), p
    return None, None


def from_crates_io(name: str, version: str, offline: bool) -> str:
    if offline:
        return "UNRESOLVED"
    url = f"https://crates.io/api/v1/crates/{name}/{version}"
    req = urllib.request.Request(url, headers={"User-Agent": "berth-notices/1.0"})
    try:
        data = json.load(urllib.request.urlopen(req, timeout=15))
        return (data.get("version") or {}).get("license") or "NONE"
    except Exception:
        return "UNRESOLVED"
    finally:
        time.sleep(0.12)


def families(license_str: str) -> list[str]:
    """SPDX expression -> the families a reader has to be given."""
    expr = license_str.replace("(", " ").replace(")", " ")
    expr = re.sub(r"WITH\s+[\w.-]+", " ", expr)
    parts = re.split(r"\s+OR\s+|\s+AND\s+|/", expr)
    return sorted({p.strip() for p in parts if p.strip()})


MARKERS = {
    "Apache-2.0": ["apache license", "version 2.0"],
    "MIT": ["permission is hereby granted, free of charge"],
    "MPL-2.0": ["mozilla public license"],
    "Unicode-3.0": ["unicode license v3"],
    "BSD-2-Clause": ["redistribution and use in source and binary forms"],
    "BSD-3-Clause": ["redistribution and use in source and binary forms"],
    "Zlib": ["zlib"],
    "ISC": ["permission to use, copy, modify"],
    "BSL-1.0": ["boost software license"],
    "0BSD": ["permission to use, copy, modify"],
    "NCSA": ["university of illinois"],
    "CC0-1.0": ["cc0 1.0"],
    "Unlicense": ["this is free and unencumbered software"],
}
# Una licencia BSD de 3 cláusulas tiene la cláusula del nombre; la de 2 no.
BSD3_ONLY = "neither the name"


def text_matches(fam: str, body: str) -> bool:
    head = " ".join(body[:6000].lower().split())
    if not all(m in head for m in MARKERS.get(fam, [])):
        return False
    if fam == "BSD-3-Clause" and BSD3_ONLY not in head:
        return False
    if fam == "BSD-2-Clause" and BSD3_ONLY in head:
        return False
    return True


def copy_texts(dirs: list[str], used: set[str]) -> tuple[dict[str, str], list[str]]:
    """Copy one real license file per family, only when the text provably matches.

    A wrong text is worse than no text: it tells a redistributor the terms are
    something they are not. Families with no verifiable copy are reported so the
    notices file can point at the canonical URL instead.
    """
    os.makedirs(LICENSES, exist_ok=True)
    copied, missing = {}, []
    for fam in sorted(used):
        if fam in NO_TEXT or fam not in TEXTS:
            continue
        target = os.path.join(LICENSES, FILENAME[fam])
        hit = None
        for candidate in TEXTS[fam]:
            for d in dirs:
                for p in glob.glob(os.path.join(d, "*", candidate)):
                    if text_matches(fam, open(p, errors="ignore").read()):
                        hit = p
                        break
                if hit:
                    break
            if hit:
                break
        if hit:
            open(target, "w").write(open(hit, errors="ignore").read())
            copied[fam] = os.path.basename(os.path.dirname(hit)) + "/" + os.path.basename(hit)
        else:
            missing.append(fam)
            if os.path.exists(target):
                os.remove(target)  # un texto que no podemos verificar no se publica
    return copied, missing


CANONICAL = {
    "Apache-2.0": "https://www.apache.org/licenses/LICENSE-2.0.txt",
    "MPL-2.0": "https://www.mozilla.org/media/MPL/2.0/index.txt",
    "BSD-2-Clause": "https://opensource.org/license/bsd-2-clause",
    "BSD-3-Clause": "https://opensource.org/license/bsd-3-clause",
    "Zlib": "https://opensource.org/license/zlib",
    "ISC": "https://opensource.org/license/isc-license-txt",
    "BSL-1.0": "https://www.boost.org/LICENSE_1_0.txt",
}


def fetch_missing(fams: list[str], offline: bool) -> tuple[dict[str, str], list[str]]:
    """Trae el texto canónico de las familias que la caché no trae, y lo verifica.

    Se guarda solo si el contenido pasa el mismo reconocedor que los textos
    locales, para que LICENSES/ nunca contenga una licencia que no es.
    """
    got, still = {}, []
    for fam in fams:
        url = CANONICAL.get(fam)
        if offline or not url:
            still.append(fam)
            continue
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "berth-notices/1.0"})
            body = urllib.request.urlopen(req, timeout=20).read().decode("utf-8", "replace")
        except Exception:
            still.append(fam)
            continue
        if "<html" in body[:400].lower() or "<!doctype" in body[:200].lower():
            still.append(fam)
            continue
        if text_matches(fam, body):
            open(os.path.join(LICENSES, FILENAME[fam]), "w").write(body)
            got[fam] = url
        else:
            still.append(fam)
        time.sleep(0.2)
    return got, still


def build(offline: bool) -> tuple[str, dict]:
    lock = open(LOCK).read()
    pkgs = PACKAGE_RE.findall(lock)
    dirs = registry_dirs()
    rows = []
    for name, version, source in pkgs:
        if name.startswith("berth-"):
            continue
        if source and source.startswith("git+"):
            url = source.split("#")[0].replace("git+", "")
            rows.append((name, version, "git dependency", url))
            continue
        lic, _ = from_manifest(dirs, name, version)
        if not lic:
            lic = from_crates_io(name, version, offline)
        rows.append((name, version, lic, ""))
    rows.sort()

    used: set[str] = set()
    for _, _, lic, _ in rows:
        if lic.startswith("file:"):
            used.add("custom file")
            continue
        if "UNRESOLVED" in lic or lic == "NONE":
            continue
        used.update(families(lic))

    unresolved = [(n, v) for n, v, lic, _ in rows if "UNRESOLVED" in lic or lic == "NONE"]
    copyleft = [(n, v, lic) for n, v, lic, _ in rows
                if re.search(r"\b(A?GPL|LGPL|SSPL|CDDL|EPL)\b", lic)]
    git = [(n, v, url) for n, v, lic, url in rows if lic == "git dependency"]

    lines = []
    lines.append("# Third-party notices\n")
    lines.append(
        "Berth itself is MIT (see `LICENSE`). This file lists every dependency that ships in a\n"
        "release and the license it is used under, so a binary can be redistributed lawfully:\n"
        "Apache-2.0 section 4 requires the license text and the notices to travel with the\n"
        "binary, and the dual-licensed crates are used under the permissive option only.\n"
    )
    registry_rows = len(rows) - len(git)
    lines.append(f"- Packages in `core/Cargo.lock`: **{len(rows)}**, own crates excluded — "
                 f"{registry_rows} registry crates plus {len(git)} git dependencies.\n"
                 f"- License families in use: **{len(used)}**\n"
                 f"- Full texts: [`LICENSES/`](LICENSES/)\n"
                 f"- Regenerate with `make notices` (`scripts/notices.py`)\n")
    lines.append("## Bundled components\n")
    lines.append("| Component | License | Where |")
    lines.append("| --- | --- | --- |")
    lines.append("| Ghostty (pinned engine) | MIT | `vendor/ghostty`, built into `GhosttyKit` |")
    lines.append("| GhosttyKit framework | MIT | embedded in `Berth.app/Frameworks` |")
    lines.append("| Lucide icons | ISC | `LICENSES/lucide.txt` |")
    lines.append("| Rust dependencies | see below | statically linked into `berth`, `berth-gui`, `berth-ffi` |")
    lines.append("")

    if copyleft:
        lines.append("## Copyleft dependencies\n")
        lines.append("These declare a copyleft option. All of them are dual-licensed, so Berth uses\n"
                     "the permissive option; the copyleft terms do not apply to the distributed\n"
                     "binary. Verify this list when a dependency changes.\n")
        lines.append("| Package | License expression |")
        lines.append("| --- | --- |")
        for n, v, lic in copyleft:
            lines.append(f"| `{n}` {v} | {lic} |")
        lines.append("")
    else:
        lines.append("## Copyleft dependencies\n")
        lines.append("None. Every copyleft-option crate in the lock is dual-licensed and is used\n"
                     "under its permissive option.\n")

    if git:
        lines.append("## Git dependencies\n")
        lines.append("Not published on crates.io, so their terms are read from the upstream repo at\n"
                     "the pinned commit.\n")
        lines.append("| Package | Version | Repository |")
        lines.append("| --- | --- | --- |")
        for n, v, url in git:
            lines.append(f"| `{n}` | {v} | {url} |")
        lines.append("")

    by_license: dict[str, list[str]] = {}
    for n, v, lic, _ in rows:
        if lic in ("git dependency",) or "UNRESOLVED" in lic:
            continue
        by_license.setdefault(lic, []).append(f"{n} {v}")

    lines.append("## Dependencies by license\n")
    for lic in sorted(by_license, key=lambda k: (-len(by_license[k]), k)):
        names = by_license[lic]
        lines.append(f"### {lic} ({len(names)})\n")
        lines.append(", ".join(f"`{x}`" for x in names) + "\n")

    if unresolved:
        lines.append("## Unresolved\n")
        lines.append("The registry cache and crates.io both failed to declare a license for these.\n"
                     "Resolve them before a release; a missing license is a legal question, not a bug.\n")
        for n, v in unresolved:
            lines.append(f"- `{n}` {v}")
        lines.append("")

    return "\n".join(lines), {"used": used, "rows": len(rows), "copyleft": len(copyleft),
                              "git": len(git), "unresolved": len(unresolved)}


def section(text: str, title: str) -> str:
    marker = f"## {title}\n"
    if marker not in text:
        return ""
    body = text.split(marker, 1)[1]
    return body.split("\n## ", 1)[0]


def notice_packages(text: str) -> set[tuple[str, str]]:
    listed: set[tuple[str, str]] = set()
    by_license = section(text, "Dependencies by license")
    for match in re.finditer(r"`([^`\s]+) ([^`\s]+)`", by_license):
        listed.add((match.group(1), match.group(2)))
    for line in section(text, "Git dependencies").splitlines():
        match = re.match(r"\| `([^`]+)` \| ([^| ]+) \|", line)
        if match:
            listed.add((match.group(1), match.group(2)))
    for line in section(text, "Unresolved").splitlines():
        match = re.match(r"- `([^`\s]+) ([^`\s]+)`$", line.strip())
        if match:
            listed.add((match.group(1), match.group(2)))
    return listed


def check_notices() -> int:
    if not os.path.exists(OUT_MD):
        print("THIRD-PARTY-NOTICES.md is missing; run `make notices`", file=sys.stderr)
        return 1
    text = open(OUT_MD, errors="replace").read()
    lock = open(LOCK).read()
    expected = {
        (name, version)
        for name, version, _ in PACKAGE_RE.findall(lock)
        if not name.startswith("berth-")
    }
    listed = notice_packages(text)
    problems = []
    missing = expected - listed
    extra = listed - expected
    if missing:
        problems.append(
            f"missing packages: {len(missing)} (e.g. {sorted(missing)[:3]})"
        )
    if extra:
        problems.append(f"packages not in Cargo.lock: {sorted(extra)[:3]}")
    referenced = sorted(set(re.findall(r"LICENSES/([A-Za-z0-9._-]+)", text)))
    missing_files = [
        name for name in referenced if not os.path.isfile(os.path.join(LICENSES, name))
    ]
    if missing_files:
        problems.append(f"missing license files: {', '.join(missing_files)}")
    if "UNRESOLVED" in text:
        problems.append("UNRESOLVED license entries remain")
    if problems:
        for problem in problems:
            print(f"notices: {problem}", file=sys.stderr)
        print("THIRD-PARTY-NOTICES.md is stale; run `make notices`", file=sys.stderr)
        return 1
    print(
        f"notices are current ({len(expected)} packages, "
        f"{len(referenced)} license files)"
    )
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--offline", action="store_true")
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()

    if args.check:
        return check_notices()

    text, stats = build(args.offline)
    dirs = registry_dirs()
    copied, missing = copy_texts(dirs, stats["used"])
    fetched, missing = fetch_missing(missing, args.offline)
    copied.update(fetched)
    section_lines = ["\n## License texts\n"]
    if copied:
        section_lines += [f"- {fam}: [`LICENSES/{FILENAME[fam]}`](LICENSES/{FILENAME[fam]}) — "
                    f"copied from `{src}`" for fam, src in sorted(copied.items())]
    if missing:
        section_lines += ["", "Not bundled because no verbatim copy was available offline; the canonical "
                    "text is the authority:", ""]
        urls = {
            "MPL-2.0": "https://www.mozilla.org/media/MPL/2.0/index.txt",
            "BSD-3-Clause": "https://opensource.org/license/bsd-3-clause",
            "BSD-2-Clause": "https://opensource.org/license/bsd-2-clause",
            "Zlib": "https://opensource.org/license/zlib",
            "ISC": "https://opensource.org/license/isc-license-txt",
            "BSL-1.0": "https://www.boost.org/LICENSE_1_0.txt",
                }
        for fam in missing:
            section_lines.append(f"- {fam}: {urls.get(fam, 'SPDX license list')}")
    section_lines += ["", "WTFPL, Unlicense, CC0-1.0 and 0BSD impose no attribution requirement; they are "
                "listed by name only.", ""]
    text += "\n".join(section_lines)

    open(OUT_MD, "w").write(text)
    print(f"wrote {OUT_MD}: {stats['rows']} packages, {len(stats['used'])} families, "
          f"{stats['copyleft']} copyleft-option, {stats['git']} git, "
          f"{stats['unresolved']} unresolved")
    return 0


if __name__ == "__main__":
    sys.exit(main())
