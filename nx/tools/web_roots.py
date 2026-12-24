#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Turn root certificates (PEM) into the C that BearSSL reads: whom the module trusts to vouch for Infinity's web servers.

    web_roots.py --refresh     take the ones in WANTED anew from the `certifi` package (Mozilla's list) into module/roots.pem
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, rsa

ROOTS = Path(__file__).resolve().parent.parent / "module" / "roots.pem"
CURVES = {"secp256r1": 23, "secp384r1": 24, "secp521r1": 25}
# Infinity's web server gets its certificates from Let's Encrypt (ISRG), and from ZeroSSL (the others) when that one fails.
WANTED = {"ISRG Root X1": "96bcec06264976f37460779acf28c5a7cfe8a3c0aae11a8ffcee05c0bddf08c6",
          "ISRG Root X2": "69729b8e15a86efc177a57afb7171dfc64add28c2fca8cf1507e34453ccb1470",
          "USERTrust RSA Certification Authority": "e793c9b02fd8aa13e21c31228accb08119643b749c898964b1746d46c3d4cbd2",
          "USERTrust ECC Certification Authority": "4ff460d54b9c86dabfbcfc5712e0400d2bed3fbc4d4fbdaa86e06adcd2a9ad7a",
          "Sectigo Public Server Authentication Root E46": "c90f26f0fb1b4018b22227519b5ca2b53e2ca5b3be5cf18efe1bef47380c5383",
          "Sectigo Public Server Authentication Root R46": "7bb647a62aeeac88bf257aa522d01ffea395e0ab45c73f93f65654ec38f25a06"}


def certificates(pem: bytes) -> list[x509.Certificate]:
    return [x509.load_pem_x509_certificate(p) for p in re.findall(rb"-----BEGIN CERTIFICATE-----.*?-----END CERTIFICATE-----", pem, re.S)]


def name_of(c: x509.Certificate) -> str:
    return c.subject.get_attributes_for_oid(x509.NameOID.COMMON_NAME)[0].value


def as_c(pem: bytes) -> str:
    def array(name: str, data: bytes) -> str:
        rows = [", ".join(f"0x{b:02x}" for b in data[i:i + 24]) for i in range(0, len(data), 24)]
        return f"static unsigned char {name}[] = {{\n    " + ",\n    ".join(rows) + "};\n"

    arrays, entries = "", []
    for i, c in enumerate(certificates(pem)):
        if not c.extensions.get_extension_for_class(x509.BasicConstraints).value.ca:
            raise ValueError(f"{name_of(c)} is no certificate authority")
        key = c.public_key()
        arrays += f"// {name_of(c)}, until {c.not_valid_after_utc:%Y-%m-%d}\n" + array(f"root{i}_name", c.subject.public_bytes())
        if isinstance(key, ec.EllipticCurvePublicKey):
            arrays += array(f"root{i}_key", key.public_bytes(serialization.Encoding.X962, serialization.PublicFormat.UncompressedPoint))
            value = f"{{BR_KEYTYPE_EC, {{.ec = {{{CURVES[key.curve.name]}, root{i}_key, sizeof root{i}_key}}}}}}"
        elif isinstance(key, rsa.RSAPublicKey):
            n = key.public_numbers()
            arrays += array(f"root{i}_key", n.n.to_bytes((n.n.bit_length() + 7) // 8, "big"))
            arrays += array(f"root{i}_exponent", n.e.to_bytes((n.e.bit_length() + 7) // 8, "big"))
            value = f"{{BR_KEYTYPE_RSA, {{.rsa = {{root{i}_key, sizeof root{i}_key, root{i}_exponent, sizeof root{i}_exponent}}}}}}"
        else:
            raise ValueError(f"{name_of(c)} has a key that BearSSL can't use")
        entries.append(f"    {{{{root{i}_name, sizeof root{i}_name}}, BR_X509_TA_CA, {value}}}")
    if not entries:
        raise ValueError("no certificate found")
    return "// Made by tools/web_roots.py. Included by module/https.h.\n#pragma once\n" + arrays + \
        "static const br_x509_trust_anchor web_roots[] = {\n" + ",\n".join(entries) + "};\n"


def refresh() -> int:
    import certifi
    found = {c.fingerprint(hashes.SHA256()).hex(): c for c in certificates(Path(certifi.where()).read_bytes())}
    text = "Whom the sign-in module trusts to vouch for Infinity's web servers (tools/web_roots.py).\n\n"
    for name, print_ in WANTED.items():
        if print_ not in found or name_of(found[print_]) != name:
            sys.exit(f"web roots: {name} isn't in certifi with the expected fingerprint")
        text += f"{name}\nSHA-256 {print_}\n" + found[print_].public_bytes(serialization.Encoding.PEM).decode() + "\n"
    ROOTS.write_text(text, encoding="ascii", newline="\n")
    print(f"{ROOTS}: {len(WANTED)} roots")
    return 0


if __name__ == "__main__":
    sys.exit(refresh() if sys.argv[1:] == ["--refresh"] else __doc__)
