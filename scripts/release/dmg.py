"""Finder window settings for dmgbuild. Run from the checkout root."""
from pathlib import Path

arch = defines["arch"]
if arch not in ("arm64", "x86_64"):
    raise ValueError("Unknown architecture")
cache = Path("target/distribution").resolve() / arch
files = [str(cache / "Doudive.app")]
symlinks = {"Applications": "/Applications"}
icon = str(Path("assets/AppIcon.icns").resolve())
background = str(cache / "install.png")
format = "ULFO"
filesystem = "HFS+"
window_rect = ((180, 140), (660, 428))
icon_locations = {"Doudive.app": (163, 203), "Applications": (497, 203)}
icon_size = 118
text_size = 13
default_view = "icon-view"
show_icon_preview = True
show_status_bar = show_tab_view = show_toolbar = show_pathbar = show_sidebar = False
