"""What is in a release, and whether any of it has a known vulnerability.

    python pack/sbom.py ENGINE_FOLDER OUT_FOLDER

Runs at every build (build.py). It writes
    sbom.cdx.json            every part, as CycloneDX 1.6, with the vulnerabilities
                             that were looked at and why they do not count
    THIRD-PARTY-NOTICES.txt  the licences
    cra-report.md            the report for the EU's Cyber Resilience Act
and STOPS THE BUILD when osv.dev knows a vulnerability that is not in
engine/vulnerabilities.json with a reason. Only names and versions of public
packages are sent there.
"""
import datetime, hashlib, json, os, re, subprocess, sys, tomllib, urllib.request, uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "engine"))
from licences import owners, parts

TARGET = "x86_64-pc-windows-msvc"
NOW = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0)


def ask(url, body=None):
    request = urllib.request.Request(url, json.dumps(body).encode() if body else None, {"Content-Type": "application/json", "User-Agent": "sbom-check"})
    for attempt in range(3):
        try:
            with urllib.request.urlopen(request, timeout=60) as answer:
                return json.load(answer)
        except OSError as e:
            if attempt == 2:
                sys.exit(f"The vulnerability database cannot be reached, so nothing may be released: {e}")


# ---- what is in it

def crates():
    """The crates that end up in the program, and those that only build it."""
    sums = {}
    for lock in ("app", "glfix", "glfix/pixman"):
        for p in tomllib.loads((ROOT / lock / "Cargo.lock").read_text())["package"]:
            sums[p["name"], p["version"]] = p.get("checksum")
    data = json.loads(subprocess.run(["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET], cwd=ROOT / "app", capture_output=True, check=True).stdout)
    by = {p["id"]: p for p in data["packages"]}
    nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
    needs = lambda i, build: [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None or build and k["kind"] == "build" for k in d["dep_kinds"])]

    def reach(build):
        seen, todo = set(), [data["resolve"]["root"]]
        while todo:
            i = todo.pop()
            if i not in seen:
                seen.add(i)
                todo += needs(i, build)
        return seen

    inside, all = reach(False), reach(True)
    for i in all:
        p = by[i]
        yield {
            "name": p["name"], "version": p["version"], "licence": (p["license"] or "").replace(" / ", " OR ").replace("/", " OR "),
            "home": p["repository"] or p["homepage"] or "", "inside": i in inside, "own": p["source"] is None and "vendor" not in Path(p["manifest_path"]).relative_to(ROOT).parts, "sha256": sums.get((p["name"], p["version"])),
            "folder": Path(p["manifest_path"]).parent, "needs": sorted(ref(by[d]["name"], by[d]["version"]) for d in needs(i, True)),
        }


def ref(name, version):
    return f"pkg:cargo/{name}@{version}"


# ---- known vulnerabilities

def about_crates(all):
    found = {}
    all = [c for c in all if not c["own"]]
    for i in range(0, len(all), 500):
        some = all[i:i + 500]
        answer = ask("https://api.osv.dev/v1/querybatch", {"queries": [{"package": {"name": c["name"], "ecosystem": "crates.io"}, "version": c["version"]} for c in some]})
        for c, r in zip(some, answer["results"]):
            for v in r.get("vulns", []):
                found.setdefault(v["id"], []).append(c)
    with ThreadPoolExecutor(8) as pool:
        for i, v in zip(found, pool.map(lambda i: ask("https://api.osv.dev/v1/vulns/" + i), found)):
            for c in found[i]:
                a = [a for a in v["affected"] if a["package"]["name"] == c["name"]]
                kind = next((a["database_specific"]["informational"] for a in a if a.get("database_specific", {}).get("informational")), "")
                yield {"id": i, "part": c["name"], "ref": ref(c["name"], c["version"]), "text": v.get("summary", ""), "kind": kind, "aliases": v.get("aliases", [])}


def about_part(part):
    """The C libraries are in no list of their own. Debian's is the most
    complete one: it names the versions that are affected."""
    if part.get("own") or part["debian"] == "-":
        return []
    system = "Debian:" + part.get("debian_release", "14")
    body = {"package": {"name": part["debian"], "ecosystem": system}, "version": part.get("debian_version", part["version"] + "-1")}
    out, page = [], None
    while True:
        answer = ask("https://api.osv.dev/v1/query", {**body, **({"page_token": page} if page else {})})
        for v in answer.get("vulns", []):
            text = v.get("details") or v.get("summary") or ""
            if part.get("only", "") in text:
                name = v["id"].removeprefix("DEBIAN-")
                out.append({"id": name, "part": part["name"], "ref": part_ref(part), "text": " ".join(text.split())[:400], "kind": "", "aliases": []})
        page = answer.get("next_page_token")
        if not page:
            return out


def judge(found, reviewed):
    """(unknown ones, all with their reason, reasons that are for nothing now)"""
    why = {(e["id"], e["part"]): e for e in reviewed}
    bad = [f for f in found if not f["kind"] and (f["id"], f["part"]) not in why]
    seen = {(f["id"], f["part"]) for f in found}
    return bad, [{**f, "reason": why.get((f["id"], f["part"]))} for f in found], [e for k, e in why.items() if k not in seen]


# ---- the files

def part_ref(part):
    return f"pkg:generic/{part['name']}@{part['version']}"


def licence(text):
    if not text:
        return {}
    plain = re.fullmatch(r"[A-Za-z0-9.+-]+", text)
    return {"licenses": [{"license": {"id": text}} if plain else {"expression": text}]}


STATE = {"not_affected": "not_affected", "fixed": "resolved_with_pedigree"}
DOWNLOADS = [
    ("Alpine Linux", "The small system for the Linux terminal and for making Debian"),
    ("Debian", "The system of ordinary VMs, from the package servers in Settings"),
]


def sbom(version, brand, all, engine, judged, bin):
    own = f"pkg:generic/{brand['id']}@{version}"
    components, needs = [], [{"ref": own, "dependsOn": sorted([ref(c["name"], c["version"]) for c in all if c["own"] and c["name"] != "microman"] + [part_ref(p) for p in engine])}]
    for c in sorted(all, key=lambda c: (c["name"], c["version"])):
        me = ref(c["name"], c["version"])
        if c["name"] == "microman":
            needs[0]["dependsOn"] += c["needs"]
            continue
        components.append({
            "type": "library", "bom-ref": me, "name": c["name"], "version": c["version"], "purl": me, "scope": "required" if c["inside"] else "excluded",
            **licence(c["licence"]), **({"hashes": [{"alg": "SHA-256", "content": c["sha256"]}]} if c["sha256"] else {}),
            **({"externalReferences": [{"type": "vcs", "url": c["home"]}]} if c["home"].startswith("http") else {}),
        })
        needs.append({"ref": me, "dependsOn": c["needs"]})
    has = owners(bin)
    for p in engine:
        files = [f for f in has if has[f] == p["name"]]
        entry = {
            "type": {"program": "application", "firmware": "firmware"}.get(p["linked"], "library"), "bom-ref": part_ref(p), "name": p["name"], "version": p["version"] or version, "purl": part_ref(p),
            "scope": "required", **licence(p["licence"]),
            "externalReferences": [{"type": k, "url": u} for k, u in (("website", p["home"]), ("source-distribution", p["source"])) if u.startswith("http")],
            "components": [{"type": "file", "bom-ref": f"file:{f}", "name": f, "hashes": [{"alg": "SHA-256", "content": hashlib.sha256((bin / f).read_bytes()).hexdigest()}]} for f in files],
        }
        if p.get("changed"):
            entry["pedigree"] = {"notes": f"Changed: {p['changed']}"}
        if p.get("note"):
            entry["description"] = p["note"]
        components.append(entry)
        needs.append({"ref": part_ref(p), "dependsOn": [part_ref(q) for q in engine if q.get("inside") in files]})
    for name, text in DOWNLOADS:
        components.append({"type": "operating-system", "bom-ref": f"download:{name}", "name": name, "scope": "excluded", "description": text + ". Not in the release: Microman fetches the current one on the user's PC."})
    for e in needs:
        e["dependsOn"] = sorted(set(e["dependsOn"]))
    seen = {}
    for f in judged:
        r = f["reason"]
        v = seen.setdefault((f["id"], json.dumps(r)), {
            "id": f["id"], "source": {"name": "OSV", "url": "https://osv.dev"}, "description": f["text"], "affects": [],
            "analysis": {"state": STATE[r["state"]], **({"justification": r["justification"]} if r["justification"] else {}), "detail": r["why"]} if r else {"state": "false_positive", "detail": f"A notice, not a vulnerability: {f['kind']}"},
        })
        v["affects"].append({"ref": f["ref"]})
    return {
        "bomFormat": "CycloneDX", "specVersion": "1.6", "serialNumber": f"urn:uuid:{uuid.uuid4()}", "version": 1,
        "metadata": {
            "timestamp": NOW.isoformat().replace("+00:00", "Z"), "tools": {"components": [{"type": "application", "name": "pack/sbom.py"}]},
            "component": {"type": "application", "bom-ref": own, "name": brand["name"], "version": version, "purl": own},
        },
        "components": components, "dependencies": needs, "vulnerabilities": list(seen.values()),
    }


def notices(brand, version, all, engine, bin):
    out = [f"{brand['name']} {version}: licences of what others made\n"]
    out.append("The VM engine (QEMU) is a separate program under the GNU General Public License,\nversion 2. Its source and that of the other engine parts is at the addresses\nbelow, and in the file with sources of every release.\n")
    texts = {}
    for p in engine:
        if p.get("own"):
            continue
        out.append(f"{p['name']} {p['version']}: {p['licence']}\n  {p['source']}" + (f"\n  changed by us: {p['changed']}" if p.get("changed") else ""))
        for f in sorted((bin / "LICENSES" / p["name"]).iterdir()):
            texts.setdefault(f.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip(), []).append(f"{p['name']} {p['version']}")
    out.append("")
    missing = []
    for c in sorted((c for c in all if c["inside"] and not c["own"]), key=lambda c: c["name"]):
        out.append(f"{c['name']} {c['version']}: {c['licence']}" + (f"  {c['home']}" if c["home"] else ""))
        found = [f for f in sorted(c["folder"].iterdir()) if f.is_file() and re.match(r"(licen[cs]e|copying|notice|unlicense|copyright)", f.name, re.I)]
        if not found:
            missing.append(f"{c['name']} {c['version']}")
        for f in found:
            texts.setdefault(f.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip(), []).append(f"{c['name']} {c['version']}")
    out.append("\nIcons of apps: Simple Icons (https://simpleicons.org), CC0-1.0. Other icons: Lucide (https://lucide.dev), ISC.")
    if missing:
        out.append("\nThese bring no licence text of their own; the licence named above applies:\n  " + ", ".join(missing))
    for text, who in texts.items():
        out.append("\n" + "=" * 78 + "\n" + "\n".join(sorted(set(who))) + "\n" + "-" * 78 + "\n" + text)
    return "\n".join(out) + "\n"


def report(brand, version, all, engine, judged):
    inside = [c for c in all if c["inside"] and not c["own"]]
    real = [f for f in judged if not f["kind"]]
    notes = [f for f in judged if f["kind"]]
    row = lambda f: f"| {f['id']} | {f['part']} | {'Fixed' if f['reason']['state'] == 'fixed' else 'Does not apply'} | {f['reason']['why']} |"
    text = (ROOT / "pack" / "cra.md").read_text(encoding="utf-8")
    values = {
        "NAME": brand["name"], "VERSION": version, "DATE": NOW.date().isoformat(), "PUBLISHER": brand["publisher"] or "**not filled in** (`publisher` in app/brand/brand.json)",
        "RELEASES": f"https://github.com/{brand['releases']}/releases" if brand["releases"] else "none", "REPOSITORY": f"https://github.com/{brand['releases']}" if brand["releases"] else "none",
        "CRATES": str(len(inside)), "BUILDING": str(len([c for c in all if not c["inside"] and not c["own"]])), "PARTS": str(len([p for p in engine if not p.get("own")])),
        "REVIEWED": str(len(real)), "TABLE": "\n".join(row(f) for f in sorted(real, key=lambda f: (f["part"], f["id"]))),
        "NOTES": "\n".join(f"- {k}: {', '.join(sorted({f['part'] for f in notes if f['kind'] == k}))}" for k in sorted({f["kind"] for f in notes})) or "- none",
    }
    text = re.sub(r"\{\{(\w+)\}\}", lambda m: values[m[1]], text)
    return text


def as_stated(engine, bin):
    """Files that are taken ready-made must be the ones that were examined."""
    for p in engine:
        for file, sum in p.get("sha256", {}).items():
            if hashlib.sha256((bin / file).read_bytes()).hexdigest() != sum:
                yield f"{file} is not from {p['name']} {p['version']}"


def main(engine_folder, out, trial=False):
    bin, out = Path(engine_folder) / "bin", Path(out)
    brand = json.loads((ROOT / "app/brand/brand.json").read_text(encoding="utf-8"))
    version = tomllib.loads((ROOT / "app/Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    all, engine = list(crates()), parts()
    owners(bin)
    other = list(as_stated(engine, bin))
    if other and not trial:
        sys.exit("engine/components.json does not match the engine: " + "; ".join(other))
    for o in other:
        print("NOT FOR RELEASE:", o)
    with ThreadPoolExecutor(8) as pool:
        some = pool.submit(lambda: list(about_crates(all)))
        found = [f for part in pool.map(about_part, engine) for f in part] + some.result()
    bad, judged, old = judge(found, json.loads((ROOT / "engine/vulnerabilities.json").read_text(encoding="utf-8")))
    for e in old:
        print(f"note: {e['id']} for {e['part']} is no longer reported; its reason can go")
    if bad:
        print("\n".join(f"KNOWN VULNERABILITY {f['id']} in {f['part']}: {f['text'][:300]}" for f in bad))
        sys.exit(f"{len(bad)} known vulnerabilities. Update the parts, or give a reason in engine/vulnerabilities.json. Nothing was built.")
    out.mkdir(parents=True, exist_ok=True)
    (out / "sbom.cdx.json").write_text(json.dumps(sbom(version, brand, all, engine, judged, bin), indent=1, ensure_ascii=False), encoding="utf-8", newline="\n")
    (out / "THIRD-PARTY-NOTICES.txt").write_text(notices(brand, version, all, engine, bin), encoding="utf-8", newline="\n")
    (out / "cra-report.md").write_text(report(brand, version, all, engine, judged), encoding="utf-8", newline="\n")
    print(f"{sum(c['inside'] for c in all)} crates in the program, {len(engine)} engine parts, {len([f for f in judged if not f['kind']])} reviewed vulnerabilities, 0 open")


if __name__ == "__main__":
    main(*sys.argv[1:3])
