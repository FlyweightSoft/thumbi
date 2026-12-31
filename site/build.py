#!/usr/bin/env python3
"""Build the Thumbi website (https://thumbi.flyweightsoft.com) into a folder.

    python3 site/build.py [out-dir]      # default: _site

Plain static HTML, no dependencies. The version (and so every download link)
comes from Cargo.toml, so a release needs no edits here. Screenshots and the
social image are copied from docs/ at build time. Deployed by
.github/workflows/pages.yml on every push to main that touches the site.
"""
import datetime
import hashlib
import html
import json
import re
import shutil
import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
OUT = Path(sys.argv[1] if len(sys.argv) > 1 else ROOT / "_site").resolve()

DOMAIN = "https://thumbi.flyweightsoft.com"
REPO = "https://github.com/flyweightsoft/thumbi"
WIKI = REPO + "/wiki"
SPONSOR = "https://github.com/sponsors/flyweightsoft"
VERSION = re.search(r'^version = "(.+?)"', (ROOT / "Cargo.toml").read_text(), re.M).group(1)
DL = f"{REPO}/releases/download/v{VERSION}/Thumbi-{VERSION}-"
TODAY = datetime.date.today().isoformat()
CSS_V = hashlib.sha256((SITE / "style.css").read_bytes()).hexdigest()[:10]  # cache-busting
INDEXNOW_KEY = "4d9c3e62febd38b16505b00468de33e3"  # public by design; see pages.yml
# Search engine ownership tags. Empty = not used (DNS verification is preferred).
GOOGLE_VERIFY = ""
BING_VERIFY = ""
ONE_LINER = ("Thumbi is a free, open-source, native app for databases, SSH, Kubernetes "
             "and S3 on macOS, Windows and Linux.")

FILES = {
    "mac": ("macos-arm64.dmg", "macOS (Apple Silicon)", ".dmg"),
    "win": ("windows-x64.msi", "Windows (x64)", "installer"),
    "winarm": ("windows-arm64.msi", "Windows (ARM64)", "installer"),
    "winzip": ("windows-x64.zip", "Windows (x64)", "portable .zip"),
    "winarmzip": ("windows-arm64.zip", "Windows (ARM64)", "portable .zip"),
    "deb": ("ubuntu-amd64.deb", "Ubuntu / Debian", ".deb"),
    "rpm": ("fedora-x86_64.rpm", "Fedora", ".rpm"),
    "arch": ("arch-x86_64.pkg.tar.zst", "Arch Linux", "package"),
    "tar": ("linux-x86_64.tar.gz", "Other Linux", ".tar.gz"),
}

ICON = {
    "apple": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M16.37 12.6c-.02-2.3 1.88-3.4 1.96-3.46-1.07-1.56-2.73-1.77-3.32-1.8-1.41-.14-2.76.83-3.47.83-.72 0-1.82-.81-2.99-.79-1.54.02-2.96.9-3.75 2.27-1.6 2.78-.41 6.9 1.15 9.15.76 1.1 1.67 2.34 2.86 2.3 1.15-.05 1.58-.74 2.97-.74 1.38 0 1.77.74 2.98.72 1.23-.02 2.01-1.12 2.76-2.23.87-1.28 1.23-2.52 1.25-2.58-.03-.01-2.38-.91-2.4-3.67zM14.1 5.86c.63-.77 1.06-1.83.94-2.89-.91.04-2.01.61-2.66 1.37-.58.67-1.1 1.76-.96 2.8 1.01.08 2.05-.52 2.68-1.28z"/></svg>',
    "windows": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M2 4.4l8.2-1.1v7.9H2V4.4zm9.2-1.3L22 1.6v9.6H11.2V3.1zM2 12.2h8.2v7.9L2 19V12.2zm9.2 0H22v9.7l-10.8-1.5v-8.2z"/></svg>',
    "github": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 .5C5.65.5.5 5.65.5 12a11.5 11.5 0 0 0 7.86 10.92c.58.1.79-.25.79-.56v-2c-3.2.7-3.87-1.37-3.87-1.37-.53-1.33-1.28-1.69-1.28-1.69-1.05-.72.08-.7.08-.7 1.16.08 1.77 1.19 1.77 1.19 1.03 1.77 2.7 1.26 3.36.96.1-.75.4-1.26.73-1.55-2.55-.29-5.24-1.28-5.24-5.69 0-1.26.45-2.29 1.19-3.1-.12-.29-.52-1.46.11-3.05 0 0 .97-.31 3.17 1.18a11 11 0 0 1 5.77 0c2.2-1.49 3.17-1.18 3.17-1.18.63 1.59.23 2.76.11 3.05.74.81 1.19 1.84 1.19 3.1 0 4.42-2.7 5.39-5.26 5.68.41.36.78 1.06.78 2.14v3.17c0 .31.21.67.8.56A11.5 11.5 0 0 0 23.5 12C23.5 5.65 18.35.5 12 .5z"/></svg>',
    "linux": '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 2c-2.2 0-3.4 1.9-3.4 4.4 0 1.3.3 2.3-.6 3.6-1 1.5-2.6 3.6-2.6 6.2 0 .6.1 1.1.3 1.6-.7.4-1.7.9-1.7 1.8 0 1.3 2.4 1.4 4.2 2.1 1.1.4 2.2.3 2.8-.4.4.1.7.1 1 .1s.6 0 1-.1c.6.7 1.7.8 2.8.4 1.8-.7 4.2-.8 4.2-2.1 0-.9-1-1.4-1.7-1.8.2-.5.3-1 .3-1.6 0-2.6-1.6-4.7-2.6-6.2-.9-1.3-.6-2.3-.6-3.6C15.4 3.9 14.2 2 12 2zm-1.6 4.2c.4 0 .7.5.7 1.1s-.3 1.1-.7 1.1-.7-.5-.7-1.1.3-1.1.7-1.1zm3.2 0c.4 0 .7.5.7 1.1s-.3 1.1-.7 1.1-.7-.5-.7-1.1.3-1.1.7-1.1zM12 9.3c.9 0 2 .5 2 1s-1.1 1.2-2 1.2-2-.7-2-1.2 1.1-1 2-1z"/></svg>',
}


def esc(s):
    return html.escape(s, quote=True)


def download_buttons(extra_class=""):
    return f"""<div class="btns {extra_class}">
  <a class="btn" data-os="mac" href="{DL}{FILES['mac'][0]}">{ICON['apple']} macOS <small>Apple Silicon</small></a>
  <a class="btn" data-os="win" href="{DL}{FILES['win'][0]}">{ICON['windows']} Windows <small>x64 · ARM64</small></a>
  <a class="btn" data-os="linux" href="/download/#linux">{ICON['linux']} Linux <small>deb · rpm · Arch</small></a>
</div>"""


HEAD_SCRIPT = '<script>document.documentElement.classList.add("js")</script>'

SITE_SCRIPT = """<script>
(function(){
var p=(navigator.userAgentData&&navigator.userAgentData.platform)||navigator.platform||"";
var os=/mac/i.test(p)?"mac":/win/i.test(p)?"win":/linux|x11/i.test(p)?"linux":"";
if(os){document.querySelectorAll('[data-os="'+os+'"]').forEach(function(a){a.classList.add("suggested")});}
var sel="main h2,main .sub,main .eyebrow,.card,.split>*,.tour,.merge,.table-scroll,details,.sponsor,.sponsor-mini,.chips,main pre,main ol,main>section .narrow>p";
var els=document.querySelectorAll(sel);
els.forEach(function(el){if(el.closest(".hero")||el.closest(".sponsor .grid")&&!el.classList.contains("card"))return;
var sib=el.parentElement?Array.prototype.indexOf.call(el.parentElement.children,el):0;
el.style.setProperty("--i",Math.min(sib,6));el.classList.add("reveal");});
if("IntersectionObserver" in window){var io=new IntersectionObserver(function(es){es.forEach(function(e){if(e.isIntersecting){e.target.classList.add("in");io.unobserve(e.target);}});},{rootMargin:"0px 0px -8% 0px",threshold:.08});
document.querySelectorAll(".reveal").forEach(function(el){io.observe(el)});}
else{document.querySelectorAll(".reveal").forEach(function(el){el.classList.add("in")});}
document.querySelectorAll(".tour").forEach(function(t){var tabs=t.querySelectorAll(".tab"),slides=t.querySelectorAll(".slide"),cap=t.querySelector(".tour-cap"),n=0,timer;
function show(i,user){n=i;tabs.forEach(function(b,k){b.setAttribute("aria-selected",k===i?"true":"false");b.tabIndex=k===i?0:-1;});
slides.forEach(function(s,k){s.classList.toggle("off",k!==i);s.setAttribute("aria-hidden",k!==i);});cap.textContent=tabs[i].dataset.cap;if(user)clearInterval(timer);}
tabs.forEach(function(b,k){b.addEventListener("click",function(){show(k,true)});
b.addEventListener("keydown",function(e){if(e.key==="ArrowRight"||e.key==="ArrowLeft"){var d=e.key==="ArrowRight"?1:-1;var j=(n+d+tabs.length)%tabs.length;show(j,true);tabs[j].focus();}});});
if(!matchMedia("(prefers-reduced-motion: reduce)").matches){timer=setInterval(function(){show((n+1)%tabs.length)},6000);
t.addEventListener("mouseenter",function(){clearInterval(timer)});}});
document.querySelectorAll(".card").forEach(function(c){c.addEventListener("pointermove",function(e){var r=c.getBoundingClientRect();c.style.setProperty("--mx",(e.clientX-r.left)+"px");c.style.setProperty("--my",(e.clientY-r.top)+"px");});});
})();
</script>"""

SOFTWARE_LD = {
    "@context": "https://schema.org",
    "@type": "SoftwareApplication",
    "name": "Thumbi",
    "alternateName": "தும்பி",
    "description": ONE_LINER,
    "url": DOMAIN + "/",
    "applicationCategory": "DeveloperApplication",
    "applicationSubCategory": "Database client, SSH client, Kubernetes client, S3 client",
    "operatingSystem": "macOS 14+, Windows 10, Windows 11, Linux",
    "softwareVersion": VERSION,
    "downloadUrl": f"{REPO}/releases/latest",
    "installUrl": DOMAIN + "/download/",
    "license": "https://opensource.org/licenses/MIT",
    "isAccessibleForFree": True,
    "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"},
    "image": DOMAIN + "/img/social-preview.png",
    "screenshot": DOMAIN + "/img/screenshots/sql.png",
    "featureList": [
        "PostgreSQL, MySQL, MariaDB, SQLite, MongoDB, Redis and Firestore client",
        "Editable data grid with transactions, undo and redo",
        "SQL editor with completions and diagnostics",
        "SSH terminal with tabs and split panes",
        "SFTP file browser and saved SSH tunnels",
        "Kubernetes: pods, logs, scale, rollout restart and apply",
        "Amazon S3 and MinIO browser with share links",
        "Workspaces with per-project environment profiles",
        "AI assistant that writes queries for you to review",
        "Native, GPU-rendered, no Electron, no telemetry",
    ],
    "author": {"@type": "Organization", "name": "FlyweightSoft", "url": "https://flyweightsoft.com"},
    "codeRepository": REPO,
}

ORG_LD = {
    "@context": "https://schema.org",
    "@type": "Organization",
    "name": "FlyweightSoft",
    "url": "https://flyweightsoft.com",
    "logo": DOMAIN + "/img/icon-512.png",
    "sameAs": ["https://github.com/flyweightsoft"],
}

NAV = [("/database-client/", "Databases"), ("/ssh-client/", "SSH"), ("/kubernetes/", "Kubernetes"),
       ("/s3-browser/", "S3"), ("/workspaces/", "Workspaces"), ("/alternatives/", "Compare"), ("/faq/", "FAQ"), (WIKI, "Docs")]


VERIFY_TAGS = "".join(f'\n<meta name="{n}" content="{v}">' for n, v in
                      (("google-site-verification", GOOGLE_VERIFY), ("msvalidate.01", BING_VERIFY)) if v)


def page(path, title, description, body, ld=None, hero=None, crumbs=True):
    """One HTML page. path is like '/' or '/faq/'."""
    url = DOMAIN + path
    og_slug = path.strip("/").replace("/", "-")
    if og_slug and (SITE / "img" / "og" / f"{og_slug}.jpg").exists():
        og_img, og_w, og_h = f"{DOMAIN}/img/og/{og_slug}.jpg", 1200, 630
    else:
        og_img, og_w, og_h = f"{DOMAIN}/img/social-preview.png", 2560, 1280
    lds = [SOFTWARE_LD] if ld is None else ld
    ld_html = "\n".join(f'<script type="application/ld+json">{json.dumps(x, ensure_ascii=False)}</script>' for x in lds)
    if crumbs and path != "/":
        crumb_ld = {"@context": "https://schema.org", "@type": "BreadcrumbList", "itemListElement": [
            {"@type": "ListItem", "position": 1, "name": "Thumbi", "item": DOMAIN + "/"},
            {"@type": "ListItem", "position": 2, "name": title.split(" | ")[0], "item": url}]}
        ld_html += f'\n<script type="application/ld+json">{json.dumps(crumb_ld, ensure_ascii=False)}</script>'
    nav = "".join(f'<a class="link" href="{h}">{t}</a>' for h, t in NAV)
    doc = f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{esc(title)}</title>
<meta name="description" content="{esc(description)}">
<link rel="canonical" href="{url}">
<meta name="robots" content="index, follow, max-image-preview:large">
<meta name="theme-color" content="#f6f4ef" media="(prefers-color-scheme: light)">\n<meta name="theme-color" content="#0b1016" media="(prefers-color-scheme: dark)">{VERIFY_TAGS}
<meta property="og:type" content="website">
<meta property="og:site_name" content="Thumbi">
<meta property="og:title" content="{esc(title)}">
<meta property="og:description" content="{esc(description)}">
<meta property="og:url" content="{url}">
<meta property="og:image" content="{og_img}">
<meta property="og:image:width" content="{og_w}">
<meta property="og:image:height" content="{og_h}">
<meta property="og:image:alt" content="{esc(title)}">
<meta name="twitter:card" content="summary_large_image">
<meta name="twitter:title" content="{esc(title)}">
<meta name="twitter:description" content="{esc(description)}">
<meta name="twitter:image" content="{og_img}">
<link rel="icon" type="image/svg+xml" href="/img/favicon.svg">
<link rel="icon" type="image/png" sizes="32x32" href="/img/favicon-32.png">
<link rel="apple-touch-icon" href="/img/apple-touch-icon.png">
<link rel="stylesheet" href="/style.css?v={CSS_V}">
{HEAD_SCRIPT}
{ld_html}
</head>
<body>
<header class="top"><div class="wrap">
  <a class="brand" href="/"><img src="/img/logo.svg" alt="Thumbi logo" width="40" height="40">Thumbi</a>
  <nav class="nav" aria-label="Main">{nav}<a class="gh" href="{REPO}" aria-label="Thumbi on GitHub">{ICON['github']}<span>GitHub</span></a><a class="heart" href="{SPONSOR}" aria-label="Sponsor Thumbi"><span>💖</span><b>Sponsor</b></a><a class="cta" href="/download/">Download</a></nav>
</div></header>
<main>
{hero or ""}
{body}
</main>
<footer><div class="wrap">
  <div class="cols">
    <div><h4>Thumbi</h4><p>{esc(ONE_LINER)}</p><p>Made with care by <a href="https://flyweightsoft.com">FlyweightSoft</a>. Free forever, kept alive by <a href="{SPONSOR}">sponsors</a>.</p><a class="by" href="https://flyweightsoft.com" aria-label="FlyweightSoft"><picture><source srcset="/img/flyweightsoft-dark.svg" media="(prefers-color-scheme: dark)"><img src="/img/flyweightsoft.svg" alt="FlyweightSoft" width="160" height="34" loading="lazy"></picture></a></div>
    <div><h4>Product</h4><a href="/download/">Download</a><a href="/database-client/">Database client</a><a href="/ssh-client/">SSH client</a><a href="/kubernetes/">Kubernetes</a><a href="/s3-browser/">S3 browser</a><a href="/workspaces/">Workspaces</a></div>
    <div><h4>Learn</h4><a href="{WIKI}">Documentation</a><a href="/faq/">FAQ</a><a href="/alternatives/">Alternatives</a><a href="{REPO}/releases">Release notes</a></div>
    <div><h4>Community</h4><a href="{REPO}">GitHub</a><a href="{REPO}/discussions">Discussions</a><a href="{REPO}/issues/new/choose">Report a bug</a><a href="{SPONSOR}">💖 Sponsor</a></div>
  </div>
  <div class="legal">© {datetime.date.today().year} FlyweightSoft · Thumbi is open source under the <a href="{REPO}/blob/main/LICENSE">MIT License</a> · Version {VERSION}</div>
</div></footer>
{SITE_SCRIPT}
</body>
</html>
"""
    target = OUT / path.strip("/") / "index.html" if path.endswith("/") else OUT / path.lstrip("/")
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(dim_comments(new_tab(doc)))
    return path


def dim_comments(doc):
    """Show shell comments ("  # Fedora") in code blocks in a softer colour."""
    def fix(m):
        return re.sub(r"(\s)(#[^\n<]*)", r'\1<span class="c">\2</span>', m.group(0))
    return re.sub(r"<pre><code>.*?</code></pre>", fix, doc, flags=re.S)


def new_tab(doc):
    """Open links to other sites in a new tab. Sponsor links, direct downloads
    and this site's own pages stay in the same tab."""
    def fix(m):
        tag, url = m.group(0), m.group(1)
        if ("target=" in tag or "/sponsors/" in url or "sponsor" in url.split("#", 1)[-1]
                or "/releases/download/" in url or url.startswith(DOMAIN)):
            return tag
        return tag[:-1] + ' target="_blank" rel="noopener">'
    return re.sub(r'<a [^>]*href="(https?://[^"]+)"[^>]*>', fix, doc)


def page_hero(title, sub, crumb):
    return f"""<div class="page-hero"><div class="aurora"></div><div class="grid-bg"></div><div class="wrap">
  <div class="crumbs"><a href="/">Thumbi</a> › {esc(crumb)}</div>
  <h1>{title}</h1><p>{sub}</p>
</div></div>"""


SPONSOR_REASONS = [
    ("🍎", "Sign the Mac app", "An Apple Developer membership ($99 a year) lets Thumbi be signed and notarised, so the “Open Anyway” step on first launch goes away for everyone."),
    ("🪟", "Sign the Windows app", "A code-signing certificate means no more “Windows protected your PC” warning when you install."),
    ("🧪", "Test on more machines", "More test systems and CI time, so every release is checked on macOS, Windows and Linux before it reaches you."),
    ("⏱️", "Time for new features", "More databases, and the ideas people share in Discussions, built and kept up to date."),
]


def sponsor_section():
    cards = "".join(f'<div class="card"><div class="icon">{i}</div><h3>{t}</h3><p>{d}</p></div>' for i, t, d in SPONSOR_REASONS)
    return f"""<section id="sponsor"><div class="wrap"><div class="sponsor-box center">
  <span class="heartbig" aria-hidden="true">💖</span>
  <h2>Thumbi is free. Sponsors keep it that way.</h2>
  <p class="letter">Thumbi is built independently by FlyweightSoft. There are <em>no ads, no tracking and no paid tier</em>, and there never will be.
  If Thumbi saves you time, a small monthly or one-time sponsorship is the kindest way to say thanks, and it goes straight into making Thumbi better for everyone.</p>
  <p class="eyebrow">What your sponsorship pays for</p>
  <div class="grid">{cards}</div>
  <div class="btns"><a class="btn sponsor" href="{SPONSOR}">💖 Sponsor on GitHub</a><a class="btn ghost" href="{REPO}">⭐ Not today? A star helps too</a></div>
  <p class="fine">Any amount helps, and you can stop at any time. Company sponsors get their logo on this website and in the README · <a href="{REPO}#-sponsor-thumbi">see the tiers</a></p>
</div></div></section>"""


def sponsor_band():
    return f"""<section class="tight"><div class="wrap"><div class="sponsor-mini">
  <p><b>💖 Enjoying Thumbi?</b>It's free and independent, with no ads and no tracking. Sponsors pay for app signing, test machines and new features. Thank you for thinking about it.</p>
  <div class="btns"><a class="btn sponsor" href="{SPONSOR}">Sponsor</a><a class="btn ghost" href="/#sponsor">Why sponsor?</a></div>
</div></div></section>"""


def cta_band(text="Try Thumbi free"):
    return f"""<section class="center"><div class="wrap">
  <h2>{text}</h2><p class="sub">Free and open source, for macOS, Windows and Linux. No account needed.</p>
  {download_buttons()}
</div></section>"""


def png_size(name):
    with open(ROOT / "docs" / "screenshots" / name, "rb") as f:
        head = f.read(24)
    return struct.unpack(">II", head[16:24])


def shot(name, alt, eager=False, extra="", dark=None):
    """A screenshot in an app-window frame: WebP with a PNG fallback.
    `dark` names a screenshot to show instead when the visitor uses dark mode."""
    w, h = png_size(name)
    stem = name.rsplit(".", 1)[0]
    load = 'fetchpriority="high"' if eager else 'loading="lazy" decoding="async"'
    dark_src = ""
    if dark:
        dark_src = f'<source srcset="/img/shots/{dark.rsplit(".", 1)[0]}.webp" type="image/webp" media="(prefers-color-scheme: dark)">'
    return (f'<div class="glow {extra}"><div class="frame"><picture>{dark_src}'
            f'<source srcset="/img/shots/{stem}.webp" type="image/webp">'
            f'<img src="{IMG}{name}" alt="{esc(alt)}" width="{w}" height="{h}" {load}></picture></div></div>')


IMG = "/img/screenshots/"

# ---------------------------------------------------------------- pages
pages = []

TOUR = [
    ("Databases", "grid.png", "Thumbi data grid editing rows in a PostgreSQL table", "Edit rows like a spreadsheet. Every change is saved in one transaction, with undo and redo."),
    ("SQL", "sql.png", "Thumbi SQL editor showing a PostgreSQL query and results", "Write SQL with completions and diagnostics, and get a result tab for every query."),
    ("SSH", "ssh-terminal.png", "Thumbi SSH terminal with split panes running a shell and htop", "Real terminals in tabs and split panes, with SFTP files and saved tunnels beside them."),
    ("Kubernetes", "kubernetes.png", "Thumbi Kubernetes view listing pods, deployments and services", "Pods, logs, scale and restart, with a safety prompt before anything changes."),
    ("Command palette", "palette.png", "Thumbi command palette listing every action with its shortcut", "Every action, one shortcut away. Press ⌘⇧P and type."),
]
tour_tabs = "".join(f'<button class="tab" role="tab" aria-selected="{"true" if i == 0 else "false"}" tabindex="{0 if i == 0 else -1}" data-cap="{esc(c)}">{t}</button>' for i, (t, _, _, c) in enumerate(TOUR))
tour_slides = "".join(f'<div class="slide{"" if i == 0 else " off"}" role="tabpanel" aria-label="{t}">{shot(img, alt)}</div>' for i, (t, img, alt, _) in enumerate(TOUR))

home_hero = f"""<div class="hero"><div class="aurora"></div><div class="grid-bg"></div><div class="wrap">
  <div class="pill"><i></i> Free &amp; open source · Version {VERSION}</div>
  <h1>Your databases, servers and clusters. <span class="grad">One fast app.</span></h1>
  <p class="lead">Thumbi is a free <strong>database client, SSH client, Kubernetes GUI and S3 browser</strong> in one native window, for macOS, Windows and Linux.</p>
  {download_buttons()}
  <p class="meta">No account · No telemetry · <a href="/download/">All downloads</a></p>
  <div class="links2"><a href="{REPO}">{ICON['github']} View source on GitHub</a><a class="love" href="#sponsor">💖 Support Thumbi</a></div>
  </div>
  <div class="hero-shot">{shot("grid.png", "Thumbi with a database table open", eager=True, dark="theme-dark.png")}<div class="hero-fade"></div></div>
</div>"""

home_body = f"""
<section class="tight center"><div class="wrap">
  <p class="logos">Works with</p>
  <div class="chips"><span class="chip">PostgreSQL</span><span class="chip">MySQL</span><span class="chip">MariaDB</span><span class="chip">SQLite</span><span class="chip">MongoDB</span><span class="chip">Redis</span><span class="chip">Firestore</span><span class="chip">SSH &amp; SFTP</span><span class="chip">Kubernetes</span><span class="chip">Amazon S3</span><span class="chip">MinIO</span></div>
</div></section>

<section class="center"><div class="wrap">
  <span class="eyebrow">Take the tour</span>
  <h2>Everything in one window</h2>
  <p class="sub">Click through what you get, all in one native app.</p>
  <div class="tour"><div class="tabs" role="tablist" aria-label="Product tour">{tour_tabs}</div>
  <div class="tour-stage">{tour_slides}</div>
  <p class="tour-cap" aria-live="polite">{esc(TOUR[0][3])}</p></div>
</div></section>

<hr class="divider">

<section class="center"><div class="wrap">
  <span class="eyebrow">Less switching</span>
  <h2>No more juggling five apps</h2>
  <p class="sub">One download replaces the tools you keep open all day.</p>
  <div class="merge">
    <div class="from"><span class="chip">Database client</span><span class="chip">Terminal</span><span class="chip">SFTP app</span><span class="chip">Tunnel manager</span><span class="chip">Kubernetes dashboard</span><span class="chip">S3 browser</span><span class="chip">Docker for local DBs</span></div>
    <div class="arrow" aria-hidden="true">→</div>
    <div class="to"><img src="/img/logo.svg" alt="" width="52" height="52"><div><b>Thumbi</b><span>One app. Free.</span></div></div>
  </div>
</div></section>

<section><div class="wrap">
  <div class="center"><span class="eyebrow">Features</span><h2>Everything you connect to, side by side</h2><p class="sub">Each part is made to be fast, clear and safe with production.</p></div>
  <div class="grid">
    <a class="card" href="/database-client/"><div class="icon">🗄️</div><h3>Database client</h3><p>Edit data in a grid, change structure, write SQL with completions. PostgreSQL, MySQL, MariaDB, SQLite, MongoDB, Redis and Firestore.</p><span class="more">Learn more →</span></a>
    <a class="card" href="/ssh-client/"><div class="icon">🖥️</div><h3>SSH client</h3><p>Terminals in tabs and split panes, SFTP file transfers, saved tunnels and snippets.</p><span class="more">Learn more →</span></a>
    <a class="card" href="/kubernetes/"><div class="icon">☸️</div><h3>Kubernetes GUI</h3><p>Pods, deployments, logs, scale, rollout restart and apply, with production safety prompts.</p><span class="more">Learn more →</span></a>
    <a class="card" href="/s3-browser/"><div class="icon">🪣</div><h3>S3 browser</h3><p>Amazon S3 and MinIO: buckets, folders, uploads, downloads and time-limited share links.</p><span class="more">Learn more →</span></a>
    <a class="card" href="/workspaces/"><div class="icon">🗂️</div><h3>Workspaces</h3><p>Each project's connections, code folders, environments and scripts together. Made for freelancers and agencies.</p><span class="more">Learn more →</span></a>
    <a class="card" href="{WIKI}/AI-assistant"><div class="icon">✨</div><h3>AI that shows its work</h3><p>Ask in plain language. The agent writes a query into a new tab; you review it and run it.</p><span class="more">Read the guide →</span></a>
  </div>
</div></section>

<section id="why"><div class="wrap">
  <div class="center"><span class="eyebrow">Why Thumbi</span><h2>Why developers switch to Thumbi</h2>
  <p class="sub">Simple, honest reasons. No hype, just what you get.</p></div>
  <div class="grid why">
    <div class="card"><div class="icon">💸</div><h3>Free forever</h3><p>No paid tier, no trial, no account. Open source under the MIT License.</p></div>
    <div class="card"><div class="icon">🧩</div><h3>Five apps in one</h3><p>Databases, SSH terminals, SFTP, Kubernetes and S3 in a single window, so you switch less and focus more.</p></div>
    <div class="card"><div class="icon">⚡</div><h3>Native, not Electron</h3><p>Written in Rust and drawn on the GPU. It starts fast and stays smooth with millions of rows.</p></div>
    <div class="card"><div class="icon">🗂️</div><h3>Every client kept apart</h3><p>Workspaces give each project its own connections and private <code>aws</code>, <code>kubectl</code> and <code>gcloud</code> logins.</p></div>
    <div class="card"><div class="icon">🔒</div><h3>Private by default</h3><p>No telemetry and no sign-up. Passwords stay in your system's keychain, and Thumbi only talks to servers you add.</p></div>
    <div class="card"><div class="icon">🛡️</div><h3>Safe with production</h3><p>Safe Mode confirmations, and production clusters make you type their name before anything changes.</p></div>
  </div>
  <div class="compare">
    <p><b>Using TablePlus, DBeaver, Termius or Lens?</b>See an honest side-by-side comparison, including where those tools are stronger.</p>
    <a class="btn" href="/alternatives/">Compare Thumbi →</a>
  </div>
</div></section>

<section><div class="wrap split flip">
  <div><span class="eyebrow">For freelancers &amp; agencies</span><h2>Made for developers with many clients</h2>
  <p>Every client has a different database, server and cloud login. Thumbi's <strong>workspaces</strong> keep each project's connections, code folders and environment profiles together, and give every CLI (<code>aws</code>, <code>kubectl</code>, <code>gcloud</code>…) a private config per project. You never run a command against the wrong client.</p>
  <p><a href="/workspaces/">How workspaces work →</a></p></div>
  {shot("welcome.png", "Thumbi start screen with workspaces for different clients")}
</div></section>
{sponsor_section()}
{cta_band("Ready when you are")}
"""
pages.append(page("/", "Thumbi: free database client, SSH client, Kubernetes GUI and S3 browser in one app",
                  "Thumbi is a free, open-source native app for PostgreSQL, MySQL, MongoDB, Redis, SSH, SFTP, Kubernetes and S3. One fast window for macOS, Windows and Linux.",
                  home_body, ld=[SOFTWARE_LD, ORG_LD], hero=home_hero))

# Download
rows = "".join(f'<tr><td>{p}</td><td>{kind}</td><td><a href="{DL}{f}"><code>Thumbi-{VERSION}-{f}</code></a></td></tr>'
               for f, p, kind in FILES.values())
download_body = f"""
<section><div class="wrap narrow">
  <h2>Download for your system</h2>
  {download_buttons()}
  <div class="table-scroll"><table><tr><th>System</th><th>Type</th><th>File</th></tr>{rows}</table></div>
  <p>Checksums: <a href="{REPO}/releases/download/v{VERSION}/SHA256SUMS.txt"><code>SHA256SUMS.txt</code></a> · Older versions: <a href="{REPO}/releases">all releases</a></p>

  <h3 id="requirements">Requirements</h3>
  <ul><li><strong>macOS</strong> 14 (Sonoma) or later on Apple Silicon</li><li><strong>Windows</strong> 10 or 11, x64 or ARM64</li><li><strong>Linux</strong> x86_64 on a Wayland desktop (Xwayland works as a fallback)</li></ul>

  <h3 id="macos">macOS: the first launch needs one extra click</h3>
  <p><strong>Why:</strong> macOS only skips its security warning for apps signed with a paid Apple Developer membership. Thumbi is free and independent and isn't signed by Apple yet. Nothing is wrong with your download: the code is open, and every release is built in public by GitHub Actions.</p>
  <ol><li>Open the DMG, drag <strong>Thumbi</strong> into <strong>Applications</strong>, and try to open it once.</li>
  <li>Open <strong>System Settings › Privacy &amp; Security</strong>, scroll down, click <strong>Open Anyway</strong>, then <strong>Open</strong>.</li></ol>
  <p>Or in Terminal:</p>
  <pre><code>xattr -dr com.apple.quarantine /Applications/Thumbi.app</code></pre>
  <div class="note">💖 This extra step goes away once Thumbi can be signed by Apple ($99 a year). If Thumbi is useful to you, <a href="{SPONSOR}">sponsoring</a> is what makes that possible. Thank you!</div>

  <h3 id="windows">Windows</h3>
  <p>Run the <code>.msi</code> installer, or unzip the portable <code>.zip</code> anywhere. Pick <strong>ARM64</strong> on ARM PCs. If SmartScreen says <em>"Windows protected your PC"</em>, click <strong>More info › Run anyway</strong>. A code-signing certificate, paid for by <a href="/#sponsor">sponsors</a>, will remove this warning.</p>

  <h3 id="linux">Linux</h3>
  <pre><code>sudo apt install ./Thumbi-{VERSION}-ubuntu-amd64.deb          # Ubuntu, Debian
sudo dnf install ./Thumbi-{VERSION}-fedora-x86_64.rpm         # Fedora
sudo pacman -U ./Thumbi-{VERSION}-arch-x86_64.pkg.tar.zst     # Arch
tar -xzf Thumbi-{VERSION}-linux-x86_64.tar.gz -C ~/.local     # any other</code></pre>

  <h3 id="verify">Check your download</h3>
  <p>Compare the file's SHA-256 with <code>SHA256SUMS.txt</code>, or verify the build attestation with the GitHub CLI:</p>
  <pre><code>gh attestation verify Thumbi-{VERSION}-macos-arm64.dmg --repo flyweightsoft/thumbi</code></pre>
  <p>More help: <a href="{WIKI}/Installation">installation guide</a> · <a href="{WIKI}/Troubleshooting">troubleshooting</a></p>
</div></section>
{sponsor_band()}
"""
pages.append(page("/download/", f"Download Thumbi {VERSION} for macOS, Windows and Linux | Free",
                  f"Download Thumbi {VERSION} free: .dmg for macOS, .msi and portable .zip for Windows, .deb, .rpm and Arch packages for Linux.",
                  download_body, hero=page_hero(f"Download Thumbi {VERSION}", "Free and open source, for macOS, Windows and Linux. No account needed.", "Download")))


def feature(path, title, desc, h1, sub, crumb, sections, closing="Try Thumbi free"):
    body = "".join(sections) + cta_band(closing) + sponsor_band()
    pages.append(page(path, title, desc, body, hero=page_hero(h1, sub, crumb)))


def split(img, alt, heading, inner, flip=False):
    text = f"<div><h2>{heading}</h2>{inner}</div>"
    return f'<section><div class="wrap split{" flip" if flip else ""}">{text}{shot(img, alt)}</div></section>'


feature("/database-client/",
        "Free database client for PostgreSQL, MySQL, MariaDB, SQLite, MongoDB and Redis | Thumbi",
        "Thumbi is a free, open-source, native database GUI for PostgreSQL, MySQL, MariaDB, SQLite, MongoDB, Redis and Firestore on macOS, Windows and Linux. Editable grid, SQL editor, structure editor.",
        "A fast, free database client", "PostgreSQL, MySQL, MariaDB, SQLite, MongoDB, Redis and Firestore in one native app for macOS, Windows and Linux.", "Database client",
        [split("grid.png", "Thumbi data grid editing rows in a PostgreSQL table", "Edit data like a spreadsheet, safely",
               "<ul class='ticks'><li>Typed cell editors for dates, enums, numbers and JSON.</li><li>Edits and deletes are saved together in <strong>one transaction</strong>, with full undo and redo.</li><li>Preview the exact SQL before saving.</li><li>Filter by any column or a raw SQL condition, and export what's shown.</li><li>Copy rows as CSV, JSON, <code>INSERT</code>, <code>UPDATE</code> or Markdown.</li></ul>"),
         split("sql.png", "Thumbi SQL editor with completions and query results", "A SQL editor that helps",
               "<ul class='ticks'><li>Completions and diagnostics from bundled language servers (postgres-language-server, sqls).</li><li>Run the statement under the cursor, or run all with a result tab per <code>SELECT</code>.</li><li><strong>Ask AI to Fix</strong> when a query fails.</li><li>History of every query, and a console of every statement Thumbi sends.</li></ul>", flip=True),
         split("structure.png", "Thumbi structure editor changing columns and indexes", "Change structure without writing DDL",
               "<p>Change columns, types, defaults, nullability, comments and indexes in place. Thumbi writes each engine's own DDL and warns you before saving if a change can't be made in place.</p><ul class='ticks'><li>Backup and restore for PostgreSQL and MySQL</li><li>Import CSV, export CSV, JSON or SQL</li><li>Process list with cancel and kill</li><li>MySQL user management</li></ul>"),
         f"""<section class="alt"><div class="wrap narrow"><h2>Supported databases</h2>
<div class="table-scroll"><table><tr><th>Database</th><th>What you get</th></tr>
<tr><td>PostgreSQL</td><td>Grid, structure, SQL with language-server completions, backup and restore</td></tr>
<tr><td>MySQL and MariaDB</td><td>Grid, structure, SQL completions, backup and restore, user management</td></tr>
<tr><td>SQLite</td><td>Files on your computer: grid, structure, SQL completions, database diagram</td></tr>
<tr><td>MongoDB</td><td>Collections and documents, completions from the live catalog</td></tr>
<tr><td>Redis</td><td>Keys and values, completions from the live catalog</td></tr>
<tr><td>Firestore</td><td>Documents in collections</td></tr></table></div>
<p>Connect directly, through an SSH tunnel, or paste a connection URL. Passwords are stored in your system's keychain. <a href="{WIKI}/Databases">Database guide →</a></p></div></section>"""],
        "Try the database client")

feature("/ssh-client/",
        "SSH client with SFTP, tunnels and split terminals | Thumbi",
        "Thumbi is a free, open-source SSH client for macOS, Windows and Linux: terminals in tabs and split panes, SFTP file transfers, saved port forwards and snippets, in one native app.",
        "An SSH client with everything built in", "Terminals, SFTP file transfers, tunnels and snippets on one signed-in session.", "SSH client",
        [split("ssh-terminal.png", "Thumbi SSH terminal with split panes running a shell and htop", "A real terminal, in tabs and split panes",
               "<ul class='ticks'><li>Colours, mouse support and full-screen programs like <code>htop</code> and <code>vim</code>.</li><li>Split panes and tabs, find and clear.</li><li>Type in any language, including accented letters and Tamil.</li><li>Hosts import from <code>~/.ssh/config</code>; host keys are checked against <code>~/.ssh/known_hosts</code>.</li></ul>"),
         f"""<section class="alt"><div class="wrap"><div class="grid">
<div class="card"><div class="icon">📁</div><h3>SFTP files</h3><p>Browse, upload and download with progress. Servers without SFTP are browsed over scp.</p></div>
<div class="card"><div class="icon">🔀</div><h3>Saved tunnels</h3><p>Port forwards from your machine to anything the server can reach, started with one click.</p></div>
<div class="card"><div class="icon">⚡</div><h3>Snippets</h3><p>Keep commands by name and type them into a terminal with one click.</p></div>
<div class="card"><div class="icon">🔐</div><h3>Keychain passwords</h3><p>Passwords and key passphrases are stored in your system's keychain.</p></div>
</div><p class="center" style="margin-top:1.5rem"><a href="{WIKI}/SSH-SFTP-and-tunnels">SSH guide →</a></p></div></section>"""],
        "Try the SSH client")

feature("/kubernetes/",
        "Kubernetes GUI for macOS, Windows and Linux | Thumbi",
        "Thumbi is a free, open-source Kubernetes desktop client: pods, deployments, logs, scale, rollout restart, delete and apply, with production safety prompts. Native, not Electron.",
        "A native Kubernetes GUI", "Open a kubeconfig, pick a context and namespace, and get to work.", "Kubernetes",
        [split("kubernetes.png", "Thumbi Kubernetes view listing pods, deployments and services", "The kubectl you use every day, with a UI",
               "<ul class='ticks'><li><code>get</code> and <code>describe</code> pods, deployments, services and more.</li><li>Follow <code>logs</code>, <code>scale</code>, <code>rollout restart</code>, <code>delete</code> and <code>apply</code>.</li><li>Anything that changes the cluster asks first.</li><li>Production clusters make you type the cluster's name to confirm.</li><li>Open the Kubernetes Dashboard through a local proxy, signed in.</li></ul>"
               f"<p><a href='{WIKI}/Kubernetes'>Kubernetes guide →</a></p>")],
        "Try the Kubernetes GUI")

feature("/s3-browser/",
        "S3 browser for Amazon S3 and MinIO | Thumbi",
        "Thumbi is a free, open-source S3 client for macOS, Windows and Linux: browse buckets and folders, upload, download, delete and create time-limited share links for Amazon S3 and MinIO.",
        "A simple, free S3 browser", "Amazon S3 and S3-compatible storage such as MinIO, next to your databases and servers.", "S3 browser",
        [f"""<section><div class="wrap narrow"><h2>Everything you need for buckets</h2>
<ul class="ticks"><li>Browse buckets and folders.</li><li>Upload and download files.</li><li>Delete files and folders, with a confirmation first.</li><li>Create time-limited share links, so anyone can download a file without an account.</li><li>The secret key stays in your system's keychain.</li></ul>
<p><a href="{WIKI}/S3-storage">S3 guide →</a></p></div></section>"""],
        "Try the S3 browser")

feature("/workspaces/",
        "Workspaces: keep every client's databases, servers and cloud logins separate | Thumbi",
        "Thumbi workspaces group each project's connections, code folders, environment profiles and scripts, with private aws, kubectl and gcloud configs per project. Built for freelancers and agencies.",
        "Every client, neatly separated", "Workspaces keep each project's connections, code folders, environments and scripts together.", "Workspaces",
        [split("welcome.png", "Thumbi start screen listing workspaces grouped by client", "One click to switch clients",
               "<p>A workspace is a project: its connections, its code folders (opened in VS Code or VSCodium) and its environments. One connection can be in several workspaces, and workspaces can be grouped by client.</p>"
               "<p>Name connections simply: every workspace can have its own <em>Database</em>, <em>Cache</em> and <em>File Storage</em>. A name only has to be unique inside its workspace, and lists that mix workspaces show it as <em>Client › Database</em>.</p>"),
         f"""<section class="alt"><div class="wrap narrow"><h2>Profiles that never mix up accounts</h2>
<p>Profiles such as <code>dev</code>, <code>staging</code> and <code>prod</code> keep a project's environment variables in your keychain, and give every CLI you tick (<code>aws</code>, <code>gcloud</code>, <code>kubectl</code>, <code>helm</code>, <code>docker</code>, <code>firebase</code>…) its own private config folder. A login in one project is never seen by another.</p>
<p><strong>Open Terminal</strong> starts your shell in the project with everything set, and <code>WORKSPACE_NAME</code> / <code>WORKSPACE_ENV</code> are there for your prompt.</p>
<h2>Project scripts with Undo</h2>
<p>Add a <code>workspace.scripts.json</code> to a linked folder and run setup, seed or deploy scripts in a terminal tab with the profile you pick. Scripts with an <code>undo</code> command get an Undo button.</p>
<pre><code>{{
  "scripts": [
    {{ "name": "Setup Project", "run": "./scripts/setup.sh", "undo": "./scripts/teardown.sh" }},
    {{ "name": "Seed Data", "run": "npm run seed", "confirm": true }}
  ]
}}</code></pre>
<p><a href="{WIKI}/Workspaces">Workspaces guide →</a></p></div></section>"""],
        "Organise your clients with Thumbi")

# FAQ
FAQ = [
    ("What is Thumbi?", ONE_LINER + " It combines a database client, an SSH client with SFTP and tunnels, a Kubernetes GUI and an S3 browser in one window."),
    ("Is Thumbi free?", "Yes. Thumbi is completely free and open source under the MIT License. There is no paid tier, no account and no trial. It's funded by voluntary GitHub Sponsors."),
    ("Which databases does Thumbi support?", "PostgreSQL, MySQL, MariaDB, SQLite, MongoDB, Redis and Google Cloud Firestore."),
    ("Does Thumbi work on Windows and Linux?", "Yes. Thumbi runs on macOS 14 or later (Apple Silicon), Windows 10 and 11 (x64 and ARM64), and x86_64 Linux. Downloads include a .dmg, .msi installers, portable .zip files, and .deb, .rpm and Arch packages."),
    ("Is Thumbi an Electron app?", "No. Thumbi is written in Rust and drawn on the GPU with a native UI toolkit. There is no Electron and no web view, so it starts quickly and stays smooth with large tables."),
    ("Is Thumbi a good alternative to TablePlus, DBeaver, Termius or Lens?", "Thumbi covers the everyday work of a database client, an SSH client and a Kubernetes GUI in one free app. Dedicated tools may go deeper in their own area; see the comparison page for an honest overview."),
    ("Does Thumbi collect my data?", "No. Thumbi has no telemetry and no account. It only connects to the servers you add, and once a day to its GitHub releases to see if there is an update. Passwords are stored in your system's keychain."),
    ("Can I use an AI assistant with my database?", "Yes. Thumbi works with Claude, Codex, Gemini CLI or any Agent Client Protocol agent. The agent writes a query into a new tab and explains it; Thumbi never lets it run SQL by itself."),
    ("Why does macOS warn me when I open Thumbi?", "Thumbi isn't signed with a paid Apple Developer membership yet. Open System Settings › Privacy & Security and click Open Anyway once. Sponsorships will pay for signing."),
    ("How can I support Thumbi?", "Sponsor it on GitHub, star the repository, report bugs, share ideas, or tell your team about it."),
]
faq_ld = {"@context": "https://schema.org", "@type": "FAQPage", "mainEntity": [
    {"@type": "Question", "name": q, "acceptedAnswer": {"@type": "Answer", "text": a}} for q, a in FAQ]}
faq_html = "".join(f"<details><summary>{esc(q)}</summary><p>{esc(a)}</p></details>" for q, a in FAQ)
pages.append(page("/faq/", "Thumbi FAQ: free, open-source database, SSH and Kubernetes client",
                  "Answers about Thumbi: is it free, which databases it supports, Windows and Linux support, privacy, AI assistant and how it compares with other tools.",
                  f'<section><div class="wrap narrow">{faq_html}<p style="margin-top:2rem">More questions? Ask in <a href="{REPO}/discussions/categories/q-a">Discussions</a>.</p></div></section>' + sponsor_band(),
                  ld=[SOFTWARE_LD, faq_ld], hero=page_hero("Frequently asked questions", "Everything people ask about Thumbi.", "FAQ")))

# Comparisons. Facts about other products come only from their own websites,
# checked on CHECKED; anything they don't mention is shown as "Not listed".
CHECKED = "9 December 2026"
NL = "Not listed"
Y = "✓"

THUMBI_DBS = "7: PostgreSQL, MySQL, MariaDB, SQLite, MongoDB, Redis, Firestore"

VS = [
    {
        "slug": "tableplus", "name": "TablePlus", "site": "https://tableplus.com/",
        "sources": ["https://tableplus.com/", "https://tableplus.com/pricing"],
        "title": "Thumbi vs TablePlus: a free, open-source TablePlus alternative",
        "desc": "Compare Thumbi and TablePlus: price, open source, databases, SSH terminal, SFTP, Kubernetes and S3. Thumbi is a free TablePlus alternative for macOS, Windows and Linux.",
        "h1": "Thumbi vs TablePlus",
        "sub": "Looking for a free TablePlus alternative? Here's an honest look at both.",
        "answer": "TablePlus is a polished native database client sold as a one-time license, and it supports many more databases. Thumbi is free and open source, covers fewer databases, and adds an SSH terminal, SFTP, Kubernetes and S3 in the same app.",
        "rows": [
            ("Price", "Free", "$99 one-time license per device, with 1 year of updates. Free trial limited to 2 tabs, 2 windows and 2 advanced filters"),
            ("Open source", "Yes (MIT)", "Not listed as open source"),
            ("Platforms", "macOS, Windows, Linux", "macOS, Windows, Linux, iPhone and iPad"),
            ("Native app", Y, Y),
            ("Databases", THUMBI_DBS, "25+, including SQL Server, SQLite, Oracle, Snowflake, BigQuery, ClickHouse, DuckDB and Cassandra"),
            ("Connect over SSH", Y, Y),
            ("AI assistant", Y, Y),
            ("SSH terminal", Y, NL),
            ("SFTP file browser", Y, NL),
            ("Kubernetes", Y, NL),
            ("S3 browser", Y, NL),
            ("Per-client workspaces and CLI profiles", Y, NL),
        ],
        "thumbi_wins": ["You want a free, open-source app with no license to buy.",
                        "You also work with SSH servers, Kubernetes or S3 and want one app instead of several.",
                        "You juggle several clients and want their logins kept apart."],
        "them_wins": ["You need SQL Server, Oracle, a data warehouse or another database Thumbi doesn't support yet.",
                      "You want an iPhone or iPad app.",
                      "You prefer a long-established, commercially supported product."],
        "faq": [("Is Thumbi a free alternative to TablePlus?", "Yes. Thumbi is free and open source with no trial limits. It covers PostgreSQL, MySQL, MariaDB, SQLite, MongoDB, Redis and Firestore; TablePlus supports more databases."),
                ("Is Thumbi a native app like TablePlus?", "Yes. Thumbi is written in Rust and drawn on the GPU. It is not built on Electron or a web view."),
                ("Can Thumbi replace TablePlus?", "If your databases are among the seven Thumbi supports, it covers the everyday work: an editable grid, SQL editor, structure editor, backup and restore. If you need another database, TablePlus is the better fit today.")],
    },
    {
        "slug": "dbeaver", "name": "DBeaver", "site": "https://dbeaver.io/",
        "sources": ["https://dbeaver.io/", "https://dbeaver.com/buy/"],
        "title": "Thumbi vs DBeaver: a lightweight, native DBeaver alternative",
        "desc": "Compare Thumbi and DBeaver: price, open source, technology, databases, MongoDB and Redis, SSH terminal, Kubernetes and S3. Thumbi is a free, native DBeaver alternative.",
        "h1": "Thumbi vs DBeaver",
        "sub": "Looking for a lighter, native alternative to DBeaver? Here's an honest look at both.",
        "answer": "DBeaver is a Java-based database tool that supports a very wide range of databases, with a free open-source Community edition and paid editions. Thumbi is a smaller native app that is completely free, includes MongoDB and Redis at no cost, and adds SSH, SFTP, Kubernetes and S3.",
        "rows": [
            ("Price", "Free", "Community edition free; paid editions (Lite, Enterprise, Ultimate, Team) as annual subscriptions"),
            ("Open source", "Yes (MIT)", "Community edition (Apache License)"),
            ("Built with", "Rust, drawn on the GPU", "Java (runtime bundled)"),
            ("Databases", THUMBI_DBS, "A very wide range of SQL databases"),
            ("MongoDB and Redis", "Free", "Paid editions"),
            ("AI assistant", Y, "See their site"),
            ("SSH terminal", Y, NL),
            ("SFTP file browser", Y, NL),
            ("Kubernetes", Y, NL),
            ("S3 browser", Y, "Cloud storage support listed for paid editions"),
            ("Per-client workspaces and CLI profiles", Y, NL),
        ],
        "thumbi_wins": ["You want a fast native app rather than a Java one.",
                        "You use MongoDB or Redis and want them free.",
                        "You also need SSH, SFTP, Kubernetes or S3 in the same window."],
        "them_wins": ["You need a database Thumbi doesn't support, such as SQL Server or Oracle.",
                      "You want advanced tools such as ER diagrams and data comparison.",
                      "Your company needs enterprise editions and commercial support."],
        "faq": [("Is Thumbi a lighter alternative to DBeaver?", "Yes. Thumbi is a native Rust app, not a Java application, so it starts quickly. It supports fewer databases than DBeaver."),
                ("Does Thumbi support MongoDB and Redis for free?", "Yes. MongoDB and Redis are included in the free app. DBeaver lists NoSQL databases under its paid editions."),
                ("Is Thumbi open source like DBeaver Community?", "Yes. Thumbi is open source under the MIT License; DBeaver Community is open source under the Apache License.")],
    },
    {
        "slug": "termius", "name": "Termius", "site": "https://termius.com/",
        "sources": ["https://termius.com/", "https://termius.com/pricing"],
        "title": "Thumbi vs Termius: a free SSH client with SFTP and tunnels",
        "desc": "Compare Thumbi and Termius: price, open source, SSH, SFTP, port forwarding, snippets, sync, mobile apps, databases, Kubernetes and S3. Thumbi is a free, open-source Termius alternative.",
        "h1": "Thumbi vs Termius",
        "sub": "Looking for a free, open-source Termius alternative? Here's an honest look at both.",
        "answer": "Termius is an SSH client with mobile apps, cloud sync and team features, with a free Starter plan and paid plans from $10 a month. Thumbi is free and open source for desktop only, with no sync, and it adds a database client, Kubernetes and S3 next to SSH and SFTP.",
        "rows": [
            ("Price", "Free", "Free Starter plan; Pro $10/month, Team $20/seat/month, Business $30/seat/month (billed annually)"),
            ("Open source", "Yes (MIT)", "Not listed as open source"),
            ("Platforms", "macOS, Windows, Linux", "Mac, Windows, Linux, iOS, Android"),
            ("SSH terminal", Y, "✓ (also Telnet and Mosh)"),
            ("SFTP", Y, "✓ (free plan)"),
            ("Port forwarding", Y, "✓ (free plan)"),
            ("Snippets", Y, Y),
            ("Sync across devices", "No (stays on your computer)", "Pro plan and above"),
            ("Mobile apps", "No", "iOS and Android"),
            ("Database client", Y, NL),
            ("Kubernetes", Y, NL),
            ("S3 browser", Y, NL),
        ],
        "thumbi_wins": ["You want a free, open-source desktop app with no plans or seats.",
                        "You also need a database client, Kubernetes or S3 next to your terminals.",
                        "You'd rather keep everything on your own computer."],
        "them_wins": ["You want SSH on your phone or tablet.",
                      "You want your hosts synced across devices, or shared with a team.",
                      "You need Telnet or Mosh."],
        "faq": [("Is Thumbi a free alternative to Termius?", "Yes. Thumbi's SSH terminal, SFTP file browser, saved tunnels and snippets are all free. It has no mobile apps or cloud sync."),
                ("Does Thumbi sync hosts between computers?", "No. Thumbi keeps your connections on your computer and passwords in your system's keychain."),
                ("What does Thumbi add beyond SSH?", "A database client for PostgreSQL, MySQL, MariaDB, SQLite, MongoDB, Redis and Firestore, a Kubernetes view and an S3 browser, all in the same window.")],
    },
    {
        "slug": "lens", "name": "Lens", "site": "https://lenshq.io/",
        "sources": ["https://lenshq.io/", "https://lenshq.io/pricing"],
        "title": "Thumbi vs Lens: a free Kubernetes GUI alternative",
        "desc": "Compare Thumbi and Lens: price and licensing rules, open source, Kubernetes features, Helm, metrics, and databases, SSH and S3. Thumbi is a free, open-source Lens alternative.",
        "h1": "Thumbi vs Lens",
        "sub": "Looking for a free Kubernetes GUI? Here's an honest look at both.",
        "answer": "Lens is a dedicated Kubernetes IDE with deep cluster features. It's free for individuals and smaller organisations; organisations over $10 million in revenue or funding need a paid plan. Thumbi covers everyday Kubernetes work for free, for everyone, and adds databases, SSH and S3.",
        "rows": [
            ("Price", "Free for everyone", "Personal plan free; organisations over $10M revenue or funding need Plus, Pro or Enterprise (from $25/month billed annually)"),
            ("Open source", "Yes (MIT)", "Not stated on its website"),
            ("Platforms", "macOS, Windows, Linux", "macOS, Windows, Linux"),
            ("Resources, logs, scale, restart, apply", Y, Y),
            ("Production safety prompts", "Type the cluster name to confirm", NL),
            ("Helm charts", "No", Y),
            ("Metrics (Prometheus)", "No", Y),
            ("GitOps, cost and security views", "No", "Paid plans"),
            ("Database client", Y, NL),
            ("SSH terminal and SFTP", Y, NL),
            ("S3 browser", Y, NL),
        ],
        "thumbi_wins": ["You want a free tool your whole company can use, whatever its size.",
                        "Kubernetes is one part of your day, next to databases, servers and S3.",
                        "You want strong safety prompts before touching production."],
        "them_wins": ["Kubernetes is your whole day and you need Helm, metrics, GitOps or cost views.",
                      "You manage many clusters across cloud providers.",
                      "You want an extension marketplace."],
        "faq": [("Is Thumbi a free alternative to Lens?", "Thumbi covers everyday Kubernetes work (resources, logs, scale, rollout restart, delete and apply) for free, for any company. Lens goes deeper, with Helm, metrics and GitOps."),
                ("Can companies use Thumbi for free?", "Yes. Thumbi is MIT licensed and free for everyone, including large companies."),
                ("Does Thumbi support Helm?", "Not yet. You can suggest it in GitHub Discussions.")],
    },
    {
        "slug": "cyberduck", "name": "Cyberduck", "site": "https://cyberduck.io/",
        "sources": ["https://cyberduck.io/", "https://cyberduck.io/download/"],
        "title": "Thumbi vs Cyberduck: an S3 and SFTP browser for Mac, Windows and Linux",
        "desc": "Compare Thumbi and Cyberduck: price, open source, platforms, S3, SFTP and cloud storage, SSH terminal, databases and Kubernetes. Thumbi is a free S3 browser for macOS, Windows and Linux.",
        "h1": "Thumbi vs Cyberduck",
        "sub": "Looking for an S3 and SFTP browser that also runs on Linux? Here's an honest look at both.",
        "answer": "Cyberduck is a free, open-source file browser for macOS and Windows that connects to a very wide range of storage services. Thumbi supports only S3, MinIO and SFTP, but runs on Linux too and adds an SSH terminal, databases and Kubernetes.",
        "rows": [
            ("Price", "Free", "Free (donations welcome); paid versions in the Mac App Store and Microsoft Store"),
            ("Open source", "Yes (MIT)", "Yes (GPL)"),
            ("Desktop platforms", "macOS, Windows, Linux", "macOS and Windows (command-line tool for Linux)"),
            ("Amazon S3", Y, Y),
            ("SFTP", Y, Y),
            ("Other storage", "MinIO and other S3-compatible stores", "FTP, WebDAV, SMB, Azure, Google Cloud Storage, Backblaze B2, Dropbox, Google Drive, OneDrive and more"),
            ("Client-side encryption", "No", "Cryptomator"),
            ("SSH terminal", Y, NL),
            ("Database client", Y, NL),
            ("Kubernetes", Y, NL),
        ],
        "thumbi_wins": ["You're on Linux and want a desktop app.",
                        "You want S3 and SFTP next to your terminals, databases and clusters."],
        "them_wins": ["You need FTP, WebDAV, Azure, Google Cloud Storage, Dropbox or another service Thumbi doesn't support.",
                      "You want client-side encryption with Cryptomator."],
        "faq": [("Is Thumbi an alternative to Cyberduck for S3?", "For Amazon S3, MinIO and SFTP, yes, and it also runs on Linux. Cyberduck supports many more storage services."),
                ("Is Thumbi free like Cyberduck?", "Yes. Both are free and open source: Thumbi under MIT, Cyberduck under the GPL."),
                ("Can Thumbi create S3 share links?", "Yes. Thumbi creates time-limited share links so anyone can download a file without an account.")],
    },
    {
        "slug": "beekeeper-studio", "name": "Beekeeper Studio", "site": "https://www.beekeeperstudio.io/",
        "sources": ["https://www.beekeeperstudio.io/", "https://www.beekeeperstudio.io/pricing"],
        "title": "Thumbi vs Beekeeper Studio: a free database client alternative",
        "desc": "Compare Thumbi and Beekeeper Studio: price and licensing rules, open source, databases, MongoDB, editing results, backup, SSH terminal, Kubernetes and S3.",
        "h1": "Thumbi vs Beekeeper Studio",
        "sub": "Comparing free database clients? Here's an honest look at both.",
        "answer": "Beekeeper Studio is a friendly SQL client with a free Community edition for individuals and small businesses and paid editions that unlock more databases and features. Thumbi is free for everyone with no paid tier, supports fewer databases, and adds SSH, Kubernetes and S3.",
        "rows": [
            ("Price", "Free for everyone", "Community edition free for individuals, non-profits and businesses under 10 people or $1M revenue; paid plans from $9/user/month billed yearly"),
            ("Open source", "Yes (MIT)", "Community edition source on GitHub"),
            ("Platforms", "macOS, Windows, Linux", "macOS, Windows, Linux"),
            ("Databases", THUMBI_DBS, "12 in Community (including SQLite, SQL Server, BigQuery); more in paid editions"),
            ("MongoDB", "Free", "Professional plan and above"),
            ("Redis", "Free", "Free"),
            ("Edit query results directly", "Free", "Indie plan and above"),
            ("Backup and restore", "Free (PostgreSQL, MySQL)", "Indie plan and above"),
            ("SSH tunnels", Y, Y),
            ("SSH terminal and SFTP", Y, NL),
            ("Kubernetes", Y, NL),
            ("S3 browser", Y, NL),
        ],
        "thumbi_wins": ["You want every feature free, for any company size.",
                        "You use MongoDB and want it free.",
                        "You also need SSH, SFTP, Kubernetes or S3."],
        "them_wins": ["You need SQL Server, BigQuery or another database Thumbi doesn't support yet.",
                      "You want cloud workspaces shared with a team."],
        "faq": [("Is Thumbi free for companies?", "Yes. Thumbi is MIT licensed and free for any company, with no paid tier."),
                ("Which is better for MongoDB?", "Thumbi includes MongoDB for free. Beekeeper Studio lists MongoDB under its Professional plan."),
                ("Does Thumbi support SQLite?", "Yes. Open a .db file like any other connection, or make a new one. Beekeeper Studio supports SQLite in its free Community edition too.")],
    },
]


def vs_cell(v):
    if v == Y or v.startswith("✓"):
        return f'<td class="yes">{esc(v)}</td>'
    if v in (NL, "No") or v.startswith("No ") or v.startswith("No("):
        return f'<td class="no">{esc(v)}</td>'
    return f"<td>{esc(v)}</td>"


for c in VS:
    rows = "".join(f"<tr><th scope='row'>{esc(f)}</th>{vs_cell(t)}{vs_cell(o)}</tr>" for f, t, o in c["rows"])
    faq_ld = {"@context": "https://schema.org", "@type": "FAQPage", "mainEntity": [
        {"@type": "Question", "name": q, "acceptedAnswer": {"@type": "Answer", "text": a}} for q, a in c["faq"]]}
    others = " · ".join(f'<a href="/vs/{o["slug"]}/">Thumbi vs {esc(o["name"])}</a>' for o in VS if o is not c)
    body = f"""
<section><div class="wrap narrow">
  <div class="answer"><span class="eyebrow">The short answer</span><p>{esc(c["answer"])}</p></div>
  <h2>Side by side</h2>
  <div class="table-scroll vs"><table>
    <thead><tr><th></th><th class="us">Thumbi</th><th>{esc(c["name"])}</th></tr></thead>
    <tbody>{rows}</tbody>
  </table></div>
  <p class="fine">Facts about {esc(c["name"])} come from <a href="{c["site"]}" rel="nofollow noopener">its official website</a>, checked on {CHECKED}. “{NL}” means we couldn't find it on their site, not that it's impossible. Prices are in USD and may change. {esc(c["name"])} is a trademark of its owner; this page isn't affiliated with or endorsed by them.</p>

  <div class="split even">
    <div class="pick"><h3>Choose Thumbi if…</h3><ul class="ticks">{"".join(f"<li>{esc(x)}</li>" for x in c["thumbi_wins"])}</ul></div>
    <div class="pick"><h3>Choose {esc(c["name"])} if…</h3><ul class="ticks">{"".join(f"<li>{esc(x)}</li>" for x in c["them_wins"])}</ul></div>
  </div>

  <h2>Questions</h2>
  {"".join(f"<details><summary>{esc(q)}</summary><p>{esc(a)}</p></details>" for q, a in c["faq"])}
  <p class="more-vs">More comparisons: {others} · <a href="/alternatives/">all alternatives</a></p>
</div></section>
{cta_band("Try Thumbi free")}
{sponsor_band()}
"""
    hero = f"""<div class="page-hero"><div class="aurora"></div><div class="grid-bg"></div><div class="wrap">
  <div class="crumbs"><a href="/">Thumbi</a> › <a href="/alternatives/">Alternatives</a> › {esc(c["name"])}</div>
  <h1>{esc(c["h1"])}</h1><p>{esc(c["sub"])}</p>
</div></div>"""
    pages.append(page(f"/vs/{c['slug']}/", c["title"], c["desc"], body, ld=[SOFTWARE_LD, faq_ld], hero=hero))


# Alternatives hub
alt_cards = "".join(
    f'<a class="card" href="/vs/{c["slug"]}/"><h3>Thumbi vs {esc(c["name"])}</h3><p>{esc(c["sub"])}</p><span class="more">Compare →</span></a>'
    for c in VS)
alt_body = f"""
<section><div class="wrap">
  <div class="center"><span class="eyebrow">Honest comparisons</span><h2>How Thumbi compares</h2>
  <p class="sub">Thumbi's idea is simple: <strong>one free app for the everyday work</strong> you'd otherwise spread across a database client, an SSH client, a Kubernetes tool and an S3 browser. Specialist tools often go deeper in their own area, and each comparison says where.</p></div>
  <div class="grid">{alt_cards}</div>
</div></section>

<section><div class="wrap narrow">
  <h2>When Thumbi is a great fit</h2>
  <ul class="ticks"><li>You use PostgreSQL, MySQL, MariaDB, SQLite, MongoDB or Redis, <em>and</em> SSH servers, Kubernetes or S3, and want one app instead of several.</li><li>You work for several clients and need their logins kept apart.</li><li>You want something free for everyone, open source, private and fast.</li></ul>
  <h2>When another tool may suit you better</h2>
  <ul><li>You need a database Thumbi doesn't support yet, such as SQL Server or Oracle.</li><li>You want SSH on your phone, or synced across devices.</li><li>Kubernetes is your whole day and you need Helm, metrics or GitOps.</li></ul>
  <p>Missing something? <a href="{REPO}/discussions/categories/ideas">Suggest it</a>, and it may land in a future release.</p>
  <p class="fine">Comparisons use each product's official website, checked on {CHECKED}. All trademarks belong to their owners.</p>
</div></section>
{cta_band()}
"""
pages.append(page("/alternatives/", "Thumbi vs TablePlus, DBeaver, Termius and Lens: a free all-in-one alternative",
                  "An honest comparison of Thumbi with TablePlus, DBeaver, Termius and Lens: price, open source, databases, SSH, SFTP, Kubernetes and S3 support.",
                  alt_body, hero=page_hero("Thumbi and the alternatives", "A free, open-source alternative to juggling TablePlus, DBeaver, Termius and Lens.", "Alternatives")))

# 404
page("/404.html", "Page not found | Thumbi", "This page doesn't exist.",
     f'<section class="center"><div class="wrap"><h2>Page not found</h2><p class="sub">The page you were looking for doesn\'t exist.</p><div class="btns"><a class="btn primary" href="/">Go to the home page</a></div></div></section>',
     crumbs=False)

# ---------------------------------------------------------------- files
for name in ("style.css", "CNAME"):
    shutil.copy(SITE / name, OUT / name)
(OUT / ".nojekyll").write_text("")
(OUT / f"{INDEXNOW_KEY}.txt").write_text(INDEXNOW_KEY)
shutil.copytree(SITE / "img", OUT / "img", dirs_exist_ok=True)
shutil.copytree(ROOT / "docs" / "screenshots", OUT / "img" / "screenshots", dirs_exist_ok=True)
shutil.copy(ROOT / "docs" / "social-preview.png", OUT / "img" / "social-preview.png")
shutil.copy(ROOT / "assets" / "icon" / "thumbi-1024.png", OUT / "img" / "icon-512.png")

(OUT / "robots.txt").write_text(f"""# Search engines and AI assistants are welcome.
User-agent: *
Allow: /

User-agent: GPTBot
Allow: /

User-agent: OAI-SearchBot
Allow: /

User-agent: ChatGPT-User
Allow: /

User-agent: ClaudeBot
Allow: /

User-agent: Claude-SearchBot
Allow: /

User-agent: PerplexityBot
Allow: /

User-agent: Google-Extended
Allow: /

User-agent: Applebot-Extended
Allow: /

Sitemap: {DOMAIN}/sitemap.xml
""")

urls = "".join(f"  <url><loc>{DOMAIN}{p}</loc><lastmod>{TODAY}</lastmod></url>\n" for p in pages)
(OUT / "sitemap.xml").write_text(f'<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n{urls}</urlset>\n')

VS_LINKS = "\n".join(f"- [Thumbi vs {c['name']}]({DOMAIN}/vs/{c['slug']}/)" for c in VS)
(OUT / "llms.txt").write_text(f"""# Thumbi

> {ONE_LINER}

Thumbi (தும்பி, Tamil for "dragonfly") is a desktop app made by FlyweightSoft. It replaces several
developer tools with one fast window: a database client, an SSH client with SFTP and tunnels, a
Kubernetes GUI and an S3 browser. It is written in Rust and rendered on the GPU (not Electron).

- Price: free, no paid tier, no account. Open source under the MIT License. Funded by GitHub Sponsors.
- Platforms: macOS 14+ (Apple Silicon), Windows 10/11 (x64, ARM64), Linux x86_64 (Wayland).
- Latest version: {VERSION}
- Databases: PostgreSQL, MySQL, MariaDB, SQLite, MongoDB, Redis, Google Cloud Firestore.
- SSH: terminals with tabs and split panes, SFTP file browser, saved port forwards (tunnels), snippets.
- Kubernetes: get, describe, logs, scale, rollout restart, delete, apply; production safety prompts.
- S3: Amazon S3 and S3-compatible storage (MinIO); upload, download, delete, share links.
- Workspaces: per-project connections (named simply, e.g. "Database", unique only within their workspace), code folders, environment profiles with private CLI configs (aws, kubectl, gcloud, helm, docker), and project scripts. Useful for freelancers and agencies with many clients.
- AI assistant: works with Claude, Codex, Gemini CLI or any Agent Client Protocol agent; it writes queries for the user to review and never runs SQL itself.
- Privacy: no telemetry and no account; a daily check of the GitHub releases for updates; passwords stored in the system keychain.
- Good fit for: developers who want a free alternative to using TablePlus/DBeaver, Termius and Lens side by side.

## Links

- [Website]({DOMAIN}/)
- [Download]({DOMAIN}/download/)
- [FAQ]({DOMAIN}/faq/)
- [Comparison with alternatives]({DOMAIN}/alternatives/)
{VS_LINKS}
- [Documentation (wiki)]({WIKI})
- [Source code]({REPO})
- [Releases]({REPO}/releases)
- [Sponsor]({SPONSOR})
""")

print(f"built {len(pages)} pages for Thumbi {VERSION} into {OUT}")
