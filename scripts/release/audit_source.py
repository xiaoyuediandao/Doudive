"""Check the Git index and optional staged .app. Never print matched credentials."""
from pathlib import Path
import re
import subprocess
import sys

from bundle import ROOT, require, validate_version

BLOCKED = (".p12", ".pem", ".key", ".p8", ".keychain-db", ".mobileprovision", ".log",
           ".wav", ".pcm", ".mp4", ".mov", ".dmg", ".m4a")
PATTERNS = [
    rb"-----BEGIN (?:OPENSSH |RSA |EC |ENCRYPTED )?PRIVATE KEY-----",
    rb"(?:gh[pousr]_[a-zA-Z0-9]{36,}|github_pat_[a-zA-Z0-9_]{60,})",
    rb"(?i)\b(?:ARK_API_KEY|DOUDIVE_REALTIME_API_KEY)\s*=\s*['\"]?[A-Za-z0-9_-]{24,}",
]


def credentials():
    env = ROOT / ".env"
    values = []
    if env.is_file():
        for line in env.read_bytes().splitlines():
            if line.strip().startswith(b"#") or b"=" not in line:
                continue
            name, value = line.split(b"=", 1)
            if re.search(b"KEY|TOKEN|SECRET|PASSWORD", name.upper()):
                raw = value.strip().strip(b"""'" """)
                if len(raw) >= 8:
                    values.append(raw)
    return values


def check(data, values):
    require(not any(value in data for value in values), "Contains a local credential")
    require(not any(re.search(pattern, data) for pattern in PATTERNS), "Contains a credential pattern")
    require(str(Path.home()).encode() not in data, "Contains an absolute home directory")


def audit():
    validate_version()
    files = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT).decode().split("\0")[:-1]
    for name in files:
        p = Path(name)
        require(not (p.name.startswith(".env") and name != ".env.example") and
                p.suffix.lower() not in BLOCKED and p.parts[0] not in
                (".codex-attachments", "target", "dist") and
                not (p.parent == Path("docs") and p.suffix == ".txt"), "Unexpected private file type")
    template = subprocess.check_output(["git", "show", ":.env.example"], cwd=ROOT)
    for line in template.splitlines():
        if not line.strip() or line.lstrip().startswith(b"#"):
            continue
        require(line.endswith(b"=") and line.count(b"=") == 1, "Do not commit example values")
    values = credentials()
    tree = subprocess.check_output(["git", "write-tree"], cwd=ROOT).strip()
    check(subprocess.check_output(["git", "archive", "--format=tar", tree], cwd=ROOT), values)
    print(f"Checked all {len(files)} tracked paths and Git snapshot {tree.decode()[:12]}")
    if len(sys.argv) > 1:
        root = Path(sys.argv[1])
        require(root.is_dir() and root.suffix == ".app", "Expected staged application")
        for p in root.rglob("*"):
            if p.is_file() and not p.is_symlink():
                check(p.read_bytes(), values)
        print("Checked embedded application files")


if __name__ == "__main__":
    audit()
