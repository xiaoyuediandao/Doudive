"""Select and verify a stable local macOS identity before replacing Doudive."""
import argparse
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys

CODESIGN = "/usr/bin/codesign"
BUNDLE = "com.doudive.macos"


def run(*args):
    return subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          check=True, text=True).stdout


def signature(app):
    if app.is_symlink() or not app.is_dir():
        raise ValueError(f"无法确认应用包 {app}")
    info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    run(CODESIGN, "--verify", "--deep", "--strict", app)
    raw = run(CODESIGN, "--display", "--verbose=2", "-r-", app)
    lines = raw.splitlines()
    def field(prefix):
        return next((s[len(prefix):].strip() for s in lines if s.startswith(prefix)), "")
    if field("Identifier=") != BUNDLE or info.get("CFBundleIdentifier") != BUNDLE:
        raise ValueError(f"应用标识与 {BUNDLE} 不一致，不能覆盖 {app}")
    # macOS displays the implicit cdhash constraint of ad hoc code
    # as a comment, even though it is the effective requirement.
    req = field("designated => ") or field("# designated => ")
    adhoc = "Signature=adhoc" in lines
    authority = field("Authority=")
    if not req or not (adhoc or authority):
        raise ValueError(f"无法读取 {app} 的签名要求")
    return authority, req, adhoc


def choose(identities, old_authorities, requested):
    choices = {k: v for k, v in identities.items()
               if v.startswith(("Apple Development:", "Developer ID Application:"))}
    if requested:
        matches = [k for k, v in choices.items() if requested.upper() == k or requested == v]
    else:
        for authority in old_authorities:
            if authority:
                matches = [k for k, v in choices.items() if v == authority]
                break
        else:
            matches = [k for k, v in choices.items() if v.startswith("Apple Development:")]
            if not matches:
                matches = list(choices)
    if len(matches) != 1:
        raise ValueError("找不到唯一且匹配的开发签名。请检查钥匙串或指定 DOUDIVE_SIGN_IDENTITY。"
                         "改用临时签名会导致系统重新询问权限，已停止构建。")
    return matches[0]


def identity(previous):
    listing = run("/usr/bin/security", "find-identity", "-v", "-p", "codesigning")
    identities = dict(re.findall(r'^\s*\d+\)\s+([0-9A-F]{40})\s+"([^"]+)"', listing, re.M))
    authorities = [signature(app)[0] for app in previous if app.exists()]
    return choose(identities, authorities, os.environ.get("DOUDIVE_SIGN_IDENTITY", "").strip())


def verify(candidate, previous, allow_ad_hoc_migration=False):
    _, new_req, ad_hoc = signature(candidate)
    if ad_hoc:
        raise ValueError("候选应用是临时签名，每次更改可能触发隐私授权。未替换。")
    for old in previous:
        _, old_req, old_ad_hoc = signature(old)
        # Check both directions. Equality of identifiers alone proves nothing
        # about whether these two versions satisfy each other's requirements.
        forward, backward = [
            subprocess.run([CODESIGN, "--verify", "--strict", "-R=" + requirement, path],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0
            for requirement, path in ((old_req, candidate), (new_req, old))
        ]
        if forward and backward:
            print(f"{old} 与候选应用的签名要求双向验证通过")
        elif old_ad_hoc and allow_ad_hoc_migration:
            print(f"{old} 为临时签名，切换到稳定开发签名后 macOS 可能重新询问钥匙串、"
                  "录屏、辅助功能和麦克风权限。", file=sys.stderr)
        else:
            raise ValueError(f"{old} 与候选应用的签名要求不兼容，升级可能要求重新授权。未替换。")


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    modes = cli.add_subparsers(dest="mode", required=True)
    select = modes.add_parser("identity")
    select.add_argument("previous", type=Path, nargs="*")
    check = modes.add_parser("verify")
    check.add_argument("candidate", type=Path)
    check.add_argument("previous", type=Path, nargs="+")
    check.add_argument("--allow-ad-hoc-migration", action="store_true")
    args = cli.parse_args()
    if args.mode == "identity":
        print(identity(args.previous))
    else:
        verify(args.candidate, args.previous, args.allow_ad_hoc_migration)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, plistlib.InvalidFileException, subprocess.CalledProcessError) as e:
        if isinstance(e, subprocess.CalledProcessError):
            sys.exit("macOS 无法验证本机签名或应用完整性，已停止。")
        sys.exit(str(e))
