#!/usr/bin/env python3
"""Fuzz ENTSO-e responses so the fixtures are realistic but not real data.

Usage: scripts/fuzz-entsoe-fixtures.py FILE [FILE ...]   (.xml or .zip, rewritten in place)

Keeps everything the parsers depend on: the document layout, element names, time intervals,
resolutions, positions, codes (document/curve/business/psr types) and bidding zone EICs.
Changes what identifies a real market situation or a real plant:
  - price.amount, quantity, nominalP: +-15 % noise per value, same number of decimals,
    zero stays zero and the sign is kept
  - document mRIDs, unit/resource mRIDs and names, reason texts: replaced by made-up ones
  - the asset of a transmission outage (Asset_RegisteredResource): id, name and location too
The noise is seeded from the file name and contents, so fuzzing the same input twice gives the
same output. Exit codes: 0 ok, 1 a file could not be read, 2 usage error.
"""
import hashlib
import io
import os
import random
import re
import sys
import zipfile

NUMERIC = ("price.amount", "quantity", "production_RegisteredResource.pSRType.powerSystemResources.nominalP")
# Identifiers of real units and resources: replaced by a stable fake EIC-like code
RESOURCE_IDS = (
    "production_RegisteredResource.mRID",
    "production_RegisteredResource.pSRType.powerSystemResources.mRID",
    "registeredResource.mRID",
)
NAMES = (
    "production_RegisteredResource.name",
    "production_RegisteredResource.pSRType.powerSystemResources.name",
    "registeredResource.name",
)


def element(tag):
    # <tag attr="...">text</tag>; the start tag may be split over lines
    return re.compile(r"(<%s(?:\s[^>]*)?>)([^<]*)(</%s>)" % (re.escape(tag), re.escape(tag)))


def digest(*parts):
    return hashlib.sha256("\0".join(parts).encode()).hexdigest()


def fuzz_number(text, rng):
    s = text.strip()
    try:
        v = float(s)
    except ValueError:
        return text
    if v == 0:
        return text
    decimals = len(s.split(".")[1]) if "." in s else 0
    out = round(v * rng.uniform(0.85, 1.15), decimals)
    if out == 0:  # keep zero meaning "zero" only
        out = v
    return f"{out:.{decimals}f}" if decimals else str(int(out))


def fuzz_xml(doc, seed):
    rng = random.Random(seed)
    for tag in NUMERIC:
        doc = element(tag).sub(lambda m: m[1] + fuzz_number(m[2], rng) + m[3], doc)

    names = {}

    def fake_name(m):
        names.setdefault(m[2], f"Fixture unit {len(names) + 1}")
        return m[1] + names[m[2]] + m[3]

    for tag in NAMES:
        doc = element(tag).sub(fake_name, doc)
    for tag in RESOURCE_IDS:
        doc = element(tag).sub(lambda m: m[1] + "46WFIXTURE" + str(int(digest(m[2]), 16))[:6] + m[3], doc)
    # Lines, cables and stations of transmission outages (A78). Their tags are plain `mRID`,
    # `name` and `location.name`, so they are only changed inside the asset element.
    # The name follows from the real one, so the same asset has the same name in every document
    # of a zip: a work is often a document per day.
    def fake_asset(m):
        block = m[0]
        block = element("mRID").sub(lambda t: t[1] + "11TFIXTURE" + str(int(digest(t[2]), 16))[:6] + t[3], block)
        block = element("name").sub(
            lambda t: t[1] + "Fixture line " + str(int(digest(t[2]), 16) % 900 + 100) + t[3], block
        )
        return element("location.name").sub(lambda t: t[1] + "Fixture location" + t[3], block)

    doc = re.sub(r"<Asset_RegisteredResource>.*?</Asset_RegisteredResource>", fake_asset, doc, flags=re.S)
    # Document mRID (direct child of the root, not a TimeSeries number such as <mRID>1</mRID>)
    doc = re.sub(
        r"(<mRID>)([^<]*[A-Za-z][^<]*)(</mRID>)",
        lambda m: m[1] + digest(seed, m[2])[: len(m[2])] + m[3],
        doc,
    )
    doc = element("text").sub(
        lambda m: m[0] if "No matching data" in m[2] else m[1] + "Fixture reason." + m[3], doc
    )
    return doc


def fuzz_file(path):
    name = os.path.basename(path)
    with open(path, "rb") as f:
        raw = f.read()
    if raw.startswith(b"PK\x03\x04"):
        src = zipfile.ZipFile(io.BytesIO(raw))
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as dst:
            for info in src.infolist():
                if info.is_dir():
                    continue
                doc = src.read(info).decode("utf-8")
                fixed = zipfile.ZipInfo(info.filename, date_time=(2020, 1, 1, 0, 0, 0))
                fixed.compress_type = zipfile.ZIP_DEFLATED
                dst.writestr(fixed, fuzz_xml(doc, digest(name, info.filename, doc)))
        out = buf.getvalue()
    else:
        doc = raw.decode("utf-8")
        out = fuzz_xml(doc, digest(name, doc)).encode("utf-8")
    with open(path, "wb") as f:
        f.write(out)


def main(argv):
    if not argv or argv[0] in ("-h", "--help"):
        print(__doc__.strip())
        return 0 if argv else 2
    rc = 0
    for path in argv:
        try:
            fuzz_file(path)
        except (OSError, UnicodeDecodeError, zipfile.BadZipFile) as e:
            print(f"error: {path}: {e}", file=sys.stderr)
            rc = 1
    return rc


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
