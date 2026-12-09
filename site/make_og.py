#!/usr/bin/env python3
"""Make the 1200x630 share images (Open Graph) for the website's pages.

    python3 site/make_og.py

Needs ImageMagick 7 (`magick`) and runs on macOS (uses the system font).
Writes site/img/og/<page>.jpg; site/build.py uses an image when one exists
for a page and falls back to docs/social-preview.png. Rerun after adding a
page or changing a page's headline here.
"""
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "site" / "img" / "og"
ICON = ROOT / "assets" / "icon" / "thumbi-1024.png"
FONT = "/System/Library/Fonts/SFNS.ttf"
BOLD = "Helvetica-Neue-Bold"

# page slug (path with "/" -> "-") : (eyebrow, headline, subline)
PAGES = {
    "download": ("DOWNLOAD", "Download Thumbi", "Free for macOS, Windows and Linux"),
    "database-client": ("DATABASE CLIENT", "A fast, free database client", "PostgreSQL · MySQL · MariaDB · MongoDB · Redis · Firestore"),
    "ssh-client": ("SSH CLIENT", "SSH, SFTP and tunnels in one app", "Terminals in tabs and split panes, files and saved tunnels"),
    "kubernetes": ("KUBERNETES", "A native Kubernetes GUI", "Pods, logs, scale, restart and apply, safely"),
    "s3-browser": ("S3 BROWSER", "A simple, free S3 browser", "Amazon S3 and MinIO: upload, download, share links"),
    "workspaces": ("WORKSPACES", "Every client, neatly separated", "Connections, code folders and private CLI logins per project"),
    "faq": ("FAQ", "Thumbi questions, answered", "Free, open source, private, and native"),
    "alternatives": ("COMPARE", "How Thumbi compares", "TablePlus · DBeaver · Termius · Lens · Cyberduck · Beekeeper Studio"),
    "vs-tableplus": ("COMPARISON", "Thumbi vs TablePlus", "A free, open-source TablePlus alternative"),
    "vs-dbeaver": ("COMPARISON", "Thumbi vs DBeaver", "A lightweight, native DBeaver alternative"),
    "vs-termius": ("COMPARISON", "Thumbi vs Termius", "A free SSH client with SFTP and tunnels"),
    "vs-lens": ("COMPARISON", "Thumbi vs Lens", "A free Kubernetes GUI for everyone"),
    "vs-cyberduck": ("COMPARISON", "Thumbi vs Cyberduck", "S3 and SFTP on macOS, Windows and Linux"),
    "vs-beekeeper-studio": ("COMPARISON", "Thumbi vs Beekeeper Studio", "A free database client, for any company"),
}


def make(slug, eyebrow, headline, sub):
    OUT.mkdir(parents=True, exist_ok=True)
    cmd = [
        "magick", "-size", "1200x630", "xc:#f6f4ef",
        # soft brand-blue and coral glows
        "(", "-size", "1000x1000", "radial-gradient:rgba(11,92,229,0.26)-rgba(11,92,229,0)", ")", "-geometry", "-380-420", "-composite",
        "(", "-size", "1000x1000", "radial-gradient:rgba(222,84,80,0.24)-rgba(222,84,80,0)", ")", "-geometry", "+620+60", "-composite",
        "(", "-size", "700x700", "radial-gradient:rgba(10,108,255,0.10)-rgba(10,108,255,0)", ")", "-geometry", "+300+260", "-composite",
        # icon and brand
        "(", str(ICON), "-resize", "84x84", ")", "-geometry", "+80+72", "-composite",
        "-font", BOLD, "-fill", "#14212a", "-pointsize", "40", "-annotate", "+184+128", "Thumbi", "-font", FONT,
        # eyebrow
        "-fill", "#0b5ce5", "-pointsize", "26", "-kerning", "4", "-annotate", "+82+262", eyebrow, "-kerning", "0",
        # headline (wrapped) and subline
        "(", "-size", "1040x190", "-background", "none", "-fill", "#14212a", "-font", BOLD, "-pointsize", "74",
        "-interline-spacing", "-6", f"caption:{headline}", ")", "-geometry", "+78+282", "-composite",
        "(", "-size", "1040x80", "-background", "none", "-fill", "#44535c", "-font", FONT, "-pointsize", "32",
        f"caption:{sub}", ")", "-geometry", "+80+478", "-composite",
        # footer
        "-fill", "#74828a", "-pointsize", "24", "-annotate", "+82+590", "thumbi.flyweightsoft.com  ·  Free & open source",
        "-strip", "-depth", "8", "-quality", "86", "-sampling-factor", "4:4:4", str(OUT / f"{slug}.jpg"),
    ]
    subprocess.run(cmd, check=True)


if __name__ == "__main__":
    for slug, (e, h, s) in PAGES.items():
        make(slug, e, h, s)
    print(f"made {len(PAGES)} images in {OUT}")
