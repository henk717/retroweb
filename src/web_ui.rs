//! Modern Browser Portal ("RetroWeb Navigator 4.08") & Contributor Admin Studio (`/` + `/_api/*`).
//!
//! Designed with 100% relative URLs and zero external CDN dependencies so it runs identically
//! on air-gapped LANs, reverse proxies, Docker, and cloud preview sandboxes.

use std::sync::atomic::Ordering;

use base64::Engine;
use serde::Deserialize;

use crate::ape_net::host_os_label;
use crate::config::{
    default_emulated_startpages, default_pipeline_order, sanitize_era, AppState, DialProgramRoute,
    DomainRule, PipelineStage, RoutingMode,
};
use crate::http_wire::{parse_query_params, HttpResponse, ParsedRequest};
use crate::local_sites::{
    delete_entire_site, delete_site_file, list_local_sites, list_site_files, read_site_text_file,
    write_site_file_bytes,
};
use crate::rss_feeds::{refresh_all_feeds, RssFeedSource};
use crate::startpages::classify_host;
use crate::throttle::ModemProfile;
use crate::wayback::{
    clear_wayback_cache, fork_cached_domain_to_local, import_domain_from_wayback,
    sanitize_domain_dir, scan_cdx_snapshots,
};

fn default_https_sslv3_enabled() -> bool {
    true
}

const STUDIO_HTML: &str = concat!(r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>RetroWeb — 1990s Startpage Proxy, RSS News Wire &amp; Restoration Studio</title>
<style>
  :root {
    --win-bg: #c0c0c0;
    --win-light: #ffffff;
    --win-mid: #dfdfdf;
    --win-dark: #808080;
    --win-darker: #202020;
    --navy-1: #000080;
    --navy-2: #1084d0;
    --teal-desktop: #008080;
    --ink: #000000;
  }
  * { box-sizing: border-box; }
  html, body {
    margin: 0; padding: 0; height: 100%; overflow: hidden;
    background: var(--teal-desktop);
    font-family: Tahoma, "MS Sans Serif", "Segoe UI", Arial, sans-serif;
    font-size: 12px; color: var(--ink);
  }
  .bevel-out {
    background: var(--win-bg);
    border-top: 2px solid var(--win-light);
    border-left: 2px solid var(--win-light);
    border-right: 2px solid var(--win-darker);
    border-bottom: 2px solid var(--win-darker);
  }
  .bevel-in {
    background: #ffffff;
    border-top: 2px solid var(--win-dark);
    border-left: 2px solid var(--win-dark);
    border-right: 2px solid var(--win-light);
    border-bottom: 2px solid var(--win-light);
  }
  .win-btn {
    background: var(--win-bg);
    border-top: 2px solid var(--win-light);
    border-left: 2px solid var(--win-light);
    border-right: 2px solid var(--win-darker);
    border-bottom: 2px solid var(--win-darker);
    padding: 3px 8px; font-family: inherit; font-size: 12px; color: #000;
    cursor: pointer; display: inline-flex; align-items: center; gap: 4px;
    user-select: none; white-space: nowrap;
  }
  .win-btn:active, .win-btn.active {
    border-top: 2px solid var(--win-darker);
    border-left: 2px solid var(--win-darker);
    border-right: 2px solid var(--win-light);
    border-bottom: 2px solid var(--win-light);
    background: #b5b5b5;
  }
  .win-btn.primary { font-weight: bold; }
  .app-shell {
    display: flex; flex-direction: column;
    height: calc(100vh - 12px); margin: 6px;
  }
  .titlebar {
    background: linear-gradient(90deg, var(--navy-1), var(--navy-2));
    color: #fff; padding: 4px 8px;
    display: flex; align-items: center; justify-content: space-between;
    font-weight: bold; font-size: 13px; letter-spacing: 0.2px;
  }
  .titlebar-left { display: flex; align-items: center; gap: 8px; }
  .title-pill {
    background: #002050; border: 1px solid #50a8ff; color: #90ffff;
    font-size: 11px; font-weight: normal; padding: 1px 6px;
  }
  .top-tabs {
    display: flex; align-items: center; gap: 4px;
    padding: 4px 6px; border-bottom: 1px solid var(--win-dark);
    flex-wrap: wrap;
  }
  .top-tabs .spacer { flex: 1; }
  .panel { display: none; flex: 1; min-height: 0; flex-direction: column; }
  .panel.active { display: flex; }
  /* One save control per category: the settings document is global, so the
     button must live where the field is, not at the top of whichever group box
     happens to carry it today. */
  .cat-save { display: flex; align-items: flex-start; gap: 8px; flex-wrap: wrap; margin: 10px 0 0; }
  .cat-save-hint { font-size: 10px; color: #444; }
  .save-sec .dot { color: #a00000; font-weight: bold; }
  .save-sec.save-ok { background: #d9f0d9; }
  .save-sec[disabled] { opacity: .6; }

  /* Operator tabs exist on the local network only, and only once the admin
     password has been satisfied. The hard boundary is in proxy.rs, which
     refuses /_api/* for any socket outside the private ranges; these rules are
     what makes the settings invisible rather than merely unreachable. */
  html.settings-hidden .top-tabs .win-btn[data-tab="feeds"],
  html.settings-hidden .top-tabs .win-btn[data-tab="editor"],
  html.settings-hidden .top-tabs .win-btn[data-tab="wayback"],
  html.settings-hidden .top-tabs .win-btn[data-tab="control"],
  html.settings-hidden #tab-feeds, html.settings-hidden #tab-editor,
  html.settings-hidden #tab-wayback, html.settings-hidden #tab-control { display: none !important; }
  .lock-screen { position: fixed; inset: 0; z-index: 500; background: #006a6a;
    display: flex; align-items: center; justify-content: center; }
  .lock-card { width: 450px; max-width: 92vw; background: #c0c0c0; border: 2px outset #dfdfdf; }
  .lock-bar { background: linear-gradient(90deg,#000080,#1084d0); color:#fff; padding:4px 8px; font-weight:bold; }
  .lock-body { padding: 14px; font-size: 12px; }

  /* Navigator Chrome */
  .nav-toolbar {
    display: flex; align-items: center; gap: 4px; padding: 4px 6px;
    border-bottom: 1px solid var(--win-dark); flex-wrap: wrap;
  }
  .nav-locbar {
    display: flex; align-items: center; gap: 6px; padding: 4px 6px;
    border-bottom: 1px solid var(--win-dark); flex-wrap: wrap;
  }
  .loc-input {
    flex: 1; min-width: 180px; padding: 3px 6px;
    font-family: "Courier New", monospace; font-size: 13px;
  }
  .throbber {
    width: 28px; height: 26px; background: #001838; color: #70e8ff;
    border-top: 2px solid var(--win-dark); border-left: 2px solid var(--win-dark);
    border-right: 2px solid var(--win-light); border-bottom: 2px solid var(--win-light);
    display: flex; align-items: center; justify-content: center;
    font-family: "Times New Roman", serif; font-size: 18px; font-weight: bold; font-style: italic;
  }
  .throbber.loading {
    animation: pulseN 0.55s infinite alternate;
    color: #ffff66; background: #003878;
  }
  @keyframes pulseN {
    from { transform: scale(0.95); background: #002050; }
    to { transform: scale(1.05); background: #0050a0; text-shadow: 0 0 6px #fff; }
  }
  .viewport-stage {
    flex: 1; min-height: 0; background: #3a3a3a;
    display: flex; justify-content: center; align-items: stretch;
    position: relative; overflow: auto;
  }
  .iframe-wrap {
    width: 100%; height: 100%; position: relative; background: #ffffff;
    box-shadow: 0 0 0 1px #000;
  }
  .iframe-wrap.vga-800 { width: 800px; max-width: 100%; margin: 0 auto; }
  .iframe-wrap.vga-640 { width: 640px; max-width: 100%; margin: 0 auto; }
  #retroFrame { width: 100%; height: 100%; border: 0; background: #fff; display: block; }
  .crt-overlay {
    display: none; pointer-events: none; position: absolute; inset: 0;
    background: linear-gradient(rgba(18,16,16,0) 50%, rgba(0,0,0,0.16) 50%);
    background-size: 100% 4px;
  }
  .iframe-wrap.crt .crt-overlay { display: block; }

  .statusbar {
    display: flex; align-items: center; gap: 6px; padding: 3px 6px;
    border-top: 1px solid var(--win-light); font-size: 11px;
  }
  .status-cell {
    padding: 2px 6px; border-top: 1px solid var(--win-dark); border-left: 1px solid var(--win-dark);
    border-right: 1px solid var(--win-light); border-bottom: 1px solid var(--win-light);
    white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
  }
  .status-main { flex: 1; }

  /* Studio Split Layouts */
  .studio-body {
    flex: 1; min-height: 0; padding: 8px; overflow: auto;
    display: flex; gap: 8px;
  }
  .col-list { width: 230px; display: flex; flex-direction: column; gap: 6px; flex-shrink: 0; }
  .col-files { width: 220px; display: flex; flex-direction: column; gap: 6px; flex-shrink: 0; }
  .col-editor { flex: 1; display: flex; flex-direction: column; gap: 6px; min-width: 0; }
  .listbox { flex: 1; overflow: auto; padding: 4px; }
  .list-item {
    padding: 4px 6px; cursor: pointer; display: flex; justify-content: space-between;
    align-items: center; gap: 4px; border-bottom: 1px dotted #d8d8d8;
  }
  .list-item:hover { background: #e4ecff; }
  .list-item.selected { background: var(--navy-1); color: #fff; }
  #codeEditor {
    flex: 1; width: 100%; resize: none; padding: 8px;
    font-family: "Courier New", Consolas, monospace; font-size: 13px; line-height: 1.4;
    background: #fffffe; color: #000; border: 0; outline: none;
  }
  select, input[type="text"], input[type="number"], input[type="password"] {
    padding: 2px 5px; font-family: inherit; font-size: 12px;
    border-top: 2px solid var(--win-dark); border-left: 2px solid var(--win-dark);
    border-right: 2px solid var(--win-light); border-bottom: 2px solid var(--win-light);
    background: #fff;
  }
  .groupbox {
    border: 1px solid var(--win-dark); box-shadow: inset 1px 1px 0 var(--win-light);
    padding: 8px; margin-bottom: 8px; background: var(--win-bg);
  }
  .groupbox h3 { margin: 0 0 6px 0; font-size: 12px; color: var(--navy-1); }
  table.win-table {
    width: 100%; border-collapse: collapse; background: #fff; font-size: 12px;
  }
  table.win-table th {
    background: #dcdcdc; text-align: left; padding: 4px 6px;
    border: 1px solid var(--win-dark); position: sticky; top: 0;
  }
  table.win-table td {
    padding: 3px 6px; border: 1px solid #e0e0e0; font-family: Tahoma, sans-serif;
  }
  .stat-grid {
    display: grid; grid-template-columns: repeat(auto-fit, minmax(125px, 1fr)); gap: 6px;
    margin-bottom: 8px;
  }
  .stat-card { padding: 6px 8px; background: #fff; }
  .stat-card .k { font-size: 10px; color: #555; text-transform: uppercase; }
  .stat-card .v { font-size: 16px; font-weight: bold; color: var(--navy-1); margin-top: 2px; }
  .badge {
    display: inline-block; padding: 1px 5px; font-size: 10px; font-weight: bold;
    background: #e0e8ff; border: 1px solid #6080c0; color: #002060;
  }
  .badge.ok { background: #dcfce7; border-color: #22c55e; color: #14532d; }
  .badge.err { background: #fee2e2; border-color: #ef4444; color: #7f1d1d; }
  .toast {
    position: fixed; right: 16px; bottom: 42px; background: #ffffcc; color: #000;
    border: 2px solid #000; padding: 6px 12px; font-weight: bold; z-index: 999;
    display: none; box-shadow: 3px 3px 0 rgba(0,0,0,0.35);
  }
</style>
</head>
<body>
<div class="app-shell bevel-out">
  <div class="titlebar">
    <div class="titlebar-left">
      <span>🌐 RetroWeb v"##, env!("CARGO_PKG_VERSION"), r##" — 1990s Proxy, SMTP/POP3/IMAP Mail, Browservice :88 &amp; Portal Studio</span>
      <span class="title-pill" id="hostOsBadge">Cosmopolitan APE</span>
    </div>
    <div style="display:flex;align-items:center;gap:8px;">
      <span id="proxyPortLabel" style="font-size:11px;color:#d8f0ff;">HTTP/FTP Proxy: :8080</span>
    </div>
  </div>

  <div class="top-tabs">
    <button class="win-btn primary active" data-tab="browser" onclick="switchTab('browser')">🧭 Retro Navigator</button>
    <button class="win-btn" id="settingsLockBtn" style="display:none" onclick="openSettingsOrUnlock()">🔒 Settings</button>
    <button class="win-btn" data-tab="control" onclick="switchTab('control')">⚙️ Proxy &amp; Vintage Setup</button>
    <button class="win-btn" data-tab="feeds" onclick="switchTab('feeds')">📰 RSS News Feeds</button>
    <button class="win-btn" data-tab="editor" onclick="switchTab('editor')">📂 Site Manager &amp; Editor</button>
    <button class="win-btn" data-tab="wayback" onclick="switchTab('wayback')">🕰️ Wayback Importer</button>
    <div class="spacer"></div>
    <label>Modem:</label>
    <select id="modemSelect" onchange="onQuickControlChange(true)">
      <option value="">Use proxy default</option>
      <option value="unlimited">Unlimited (LAN / T3)</option>
      <option value="isdn_128k">ISDN 128 kbps</option>
      <option value="v90_56k">56k V.90 Modem</option>
      <option value="v34_33k">33.6k V.34+</option>
      <option value="v34_28k">28.8k V.34</option>
      <option value="v32_14k">14.4k V.32bis</option>
      <option value="bell_9600">9600 Baud</option>
    </select>

    <label>Era:</label>
    <select id="eraSelect" onchange="onQuickControlChange()">
      <option value="auto" selected>Automatic (client OS)</option>
      <option value="1995">1995</option>
      <option value="1996">1996</option>
      <option value="1997">1997</option>
      <option value="1998">1998</option>
      <option value="1999">1999</option>
      <option value="2000">2000</option>
      <option value="2001">2001</option>
      <option value="2002">2002</option>
      <option value="2003">2003</option>
      <option value="2004">2004</option>
      <option value="2005">2005</option>
      <option value="2006">2006</option>
      <option value="2007">2007</option>
      <option value="2008">2008</option>
      <option value="2009">2009</option>
      <option value="2010">2010</option>
      <option value="2011">2011</option>
      <option value="2012">2012</option>
      <option value="2013">2013</option>
      <option value="2014">2014</option>
      <option value="2015">2015</option>
      <option value="2016">2016</option>
      <option value="2017">2017</option>
      <option value="2018">2018</option>
      <option value="2019">2019</option>
      <option value="2020">2020</option>
      <option value="2021">2021</option>
      <option value="2022">2022</option>
      <option value="2023">2023</option>
      <option value="2024">2024</option>
      <option value="2025">2025</option>
      <option value="2026">2026</option>
    </select>
    <label>Mode:</label>
    <select id="modeSelect" onchange="onQuickControlChange()">
      <option value="hybrid">Hybrid (Startpages + Local + Wayback + Browservice/raw live)</option>
      <option value="local_wayback">Startpages + Local + Wayback</option>
      <option value="local_only">Startpages + Local Only</option>
      <option value="live_raw">Live Web (raw upstream)</option>
    </select>
    <button class="win-btn primary save-sec" id="quickBarSave" data-save="global" onclick="saveFromSection(this)" title="Save proxy mode, era, modem and every other RetroWeb setting">💾 Save<span class="dot"></span></button>
  </div>

  <!-- TAB 1: RETRO NAVIGATOR -->
  <div id="tab-browser" class="panel active">
    <div class="nav-toolbar">
      <button class="win-btn" onclick="navBack()">◀</button>
      <button class="win-btn" onclick="navForward()">▶</button>
      <button class="win-btn" onclick="navReload()">↻</button>
      <button class="win-btn" onclick="navStop()">✖</button>
      <span style="color:#555;">|</span>
      <button class="win-btn primary" onclick="navigateTo('http://www.msn.com/')">🦋 MSN.com</button>
      <button class="win-btn" onclick="navigateTo('http://www.hotmail.com/')">✉️ Hotmail</button>
      <button class="win-btn" onclick="navigateTo('http://www.yahoo.com/')">❗ Yahoo!</button>
      <button class="win-btn" onclick="navigateTo('http://www.google.com/')">🔍 Google</button>
      <button class="win-btn" onclick="navigateTo('http://www.prodigy.com/')">⭐ Prodigy</button>
      <button class="win-btn" onclick="navigateTo('http://www.aol.com/')">🔺 AOL.com</button>
      <button class="win-btn" onclick="navigateTo('http://www.mindspring.com/')">🌐 MindSpring</button>
      <button class="win-btn" onclick="navigateTo('http://home.netscape.com/')">⛵ Netscape</button>
      <button class="win-btn" title="Live Browservice Viewport on Proxy-Only Port :88" onclick="navigateTo('http://example.com:88/')">🖥️ :88 Live</button>
      <button class="win-btn" title="Dynamic Legacy Site Simulation Framework Demo" onclick="navigateTo('http://sim.retroweb.org/')">Dynamic Pages</button>
      <button class="win-btn" onclick="navigateTo('ftp://ftp.retroweb.org/pub/')">💾 FTP</button>
      <div style="flex:1"></div>
      <label>Screen:</label>
      <select id="screenSizeSelect" onchange="updateViewportStyle()">
        <option value="full">Full Window</option>
        <option value="800">800×600 SVGA</option>
        <option value="640">640×480 VGA</option>
      </select>
      <label style="display:inline-flex;align-items:center;gap:3px;cursor:pointer;">
        <input type="checkbox" id="crtToggle" onchange="updateViewportStyle()"> CRT
      </label>
      <button class="win-btn primary save-sec" id="navToolbarSave" data-save="global" onclick="saveFromSection(this)" title="Save screen size, CRT emulation and every other RetroWeb setting">💾 Save<span class="dot"></span></button>
    </div>

    <form class="nav-locbar" onsubmit="event.preventDefault(); navigateTo(document.getElementById('urlInput').value);">
      <strong>Netsite:</strong>
      <input type="text" id="urlInput" class="loc-input" value="http://www.msn.com/" spellcheck="false">
      <button type="submit" class="win-btn primary">Go!</button>
      <button type="button" class="win-btn" title="Copy cached Wayback files for this domain into editable Local Sites" onclick="forkCurrentDomain()">🛠️ Edit / Fork Site</button>
      <div id="throbber" class="throbber" title="RetroWeb Navigator Status">R</div>
    </form>

    <div class="viewport-stage">
      <div id="iframeWrap" class="iframe-wrap">
        <iframe id="retroFrame" src="/_proxy/http://www.msn.com/"></iframe>
        <div class="crt-overlay"></div>
      </div>
    </div>

    <div class="statusbar">
      <div class="status-cell">🔓 Plain HTTP (90s Authentic)</div>
      <div class="status-cell status-main" id="navStatusText">Document: Done</div>
      <div class="status-cell" id="navCurrentHost">www.msn.com</div>
    </div>
  </div>

  <!-- TAB 2: BUILT-IN RSS NEWS FEEDS MANAGER -->
  <div id="tab-feeds" class="panel">
    <div class="studio-body" style="flex-direction:column;">
      <div class="groupbox">
        <div style="display:flex;justify-content:space-between;align-items:center;flex-wrap:wrap;gap:8px;">
          <div>
            <h3 style="margin:0;">📰 Built-In RSS / Atom / JSON News Aggregator</h3>
            <div style="font-size:11px;color:#333;margin-top:2px;">
              Populates headlines &amp; full-text HTML 3.2 reader pages across <b>MSN.com</b>, <b>Yahoo!</b>, <b>AOL.com</b>, <b>Prodigy</b>, <b>MindSpring</b>, and <b>Google</b>
            </div>
          </div>
          <div style="display:flex;gap:6px;align-items:center;">
            <label>Auto-Refresh (min):</label>
            <input type="number" id="feedRefreshMins" value="15" min="1" max="1440" style="width:60px;">
            <button class="win-btn primary" onclick="forceRefreshFeeds()">↻ Crawl &amp; Refresh All Feeds Now</button>
          </div>
        </div>
        <div style="display:flex;gap:6px;flex-wrap:wrap;margin-top:8px;">
          <input type="text" id="newFeedName" placeholder="Source Name (e.g. OSNews)" size="18">
          <input type="text" id="newFeedUrl" placeholder="RSS / Atom / JSON URL (https://...)" size="42" style="flex:1;min-width:200px;">
          <input type="text" id="newFeedCat" value="Technology" placeholder="Channel / Category" size="18">
          <button class="win-btn primary" onclick="addRssFeed()">+ Add RSS Feed</button>
        </div>
        <div class="cat-save"><button class="win-btn primary save-sec" data-save="feeds" onclick="saveFromSection(this)" title="Save this category. RetroWeb keeps one settings document, so this commits every pending change on the page.">💾 Save<span class="dot"></span></button><span class="cat-save-hint">saves the feed list and the auto-refresh interval</span></div>
      </div>

      <div style="display:flex;gap:8px;flex:1;min-height:0;">
        <div style="flex:1;display:flex;flex-direction:column;min-height:0;">
          <strong>Configured Feed Sources (<span id="feedSourceCount">0</span>)</strong>
          <div class="bevel-in" style="flex:1;overflow:auto;margin-top:4px;">
            <table class="win-table">
              <thead><tr><th>On</th><th>Name</th><th>Category</th><th>Feed URL</th><th>Status</th><th>Del</th></tr></thead>
              <tbody id="feedsTableBody"></tbody>
            </table>
          </div>
        </div>

        <div style="flex:1;display:flex;flex-direction:column;min-height:0;">
          <strong>Cached Live News Articles (<span id="feedArticleCount">0</span>) — Click to Read in MSN.com</strong>
          <div class="bevel-in" style="flex:1;overflow:auto;margin-top:4px;">
            <table class="win-table">
              <thead><tr><th>Source</th><th>Category</th><th>Headline</th><th>Open</th></tr></thead>
              <tbody id="articlesPreviewBody"></tbody>
            </table>
          </div>
        </div>
      </div>
    </div>
  </div>

  <!-- TAB 3: SITE MANAGER & FILE EDITOR -->
  <div id="tab-editor" class="panel">
    <div class="studio-body">
      <div class="col-list">
        <div style="display:flex;justify-content:space-between;align-items:center;">
          <strong>Local Domains (`data/sites/`)</strong>
          <button class="win-btn primary" onclick="promptNewSite()">+ Site</button>
        </div>
        <div id="siteListBox" class="listbox bevel-in"></div>
        <button class="win-btn" onclick="openSelectedSiteInBrowser()">🧭 Open Site in Navigator</button>
        <button class="win-btn" onclick="deleteSelectedSite()">🗑️ Delete Entire Site</button>
      </div>

      <div class="col-files">
        <div style="display:flex;justify-content:space-between;align-items:center;">
          <strong id="filesHeaderLabel">Files</strong>
          <button class="win-btn" onclick="promptNewFile()">+ File</button>
        </div>
        <div id="fileListBox" class="listbox bevel-in"></div>
        <label class="win-btn" style="justify-content:center;">
          📤 Upload Binary / Image
          <input type="file" id="binaryUploadInput" style="display:none" onchange="uploadBinaryAsset(this)">
        </label>
        <button class="win-btn" onclick="deleteSelectedFile()">🗑️ Delete Selected File</button>
      </div>

      <div class="col-editor">
        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap;">
          <strong id="editingPathLabel" style="flex:1;font-family:monospace;">Select a file to edit...</strong>
          <button class="win-btn" onclick="insertSnippet('table')">+ Table</button>
          <button class="win-btn" onclick="insertSnippet('marquee')">+ Marquee</button>
          <button class="win-btn" onclick="insertSnippet('counter')">+ Hit Counter</button>
          <button class="win-btn" onclick="insertSnippet('badge')">+ 88x31 Badge</button>
          <button class="win-btn primary" onclick="saveCurrentFile()">💾 Save File (Ctrl+S)</button>
        </div>
        <div class="bevel-in" style="flex:1;display:flex;min-height:0;">
          <textarea id="codeEditor" spellcheck="false" placeholder="Select a site on the left, then click any HTML/CSS/TXT file to edit it live..."></textarea>
        </div>
      </div>
    </div>
  </div>

  <!-- TAB 4: WAYBACK SNAPSHOT IMPORTER -->
  <div id="tab-wayback" class="panel">
    <div class="studio-body" style="flex-direction:column;">
      <div class="groupbox">
        <h3>🕰️ Import Historical Website from Internet Archive (Wayback Machine `id_` Raw Mode)</h3>
        <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap;">
          <label>Domain:</label>
          <input type="text" id="wbDomainInput" value="www.spacejam.com" size="26" placeholder="e.g. www.3dfx.com">
          <label>Target Era / Year:</label>
          <input type="text" id="wbEraInput" value="1997" size="8">
          <label>Max Pages:</label>
          <input type="number" id="wbMaxPages" value="12" min="1" max="50" style="width:60px;">
          <button class="win-btn" onclick="scanWaybackCdx()">🔍 Scan CDX Index</button>
          <button class="win-btn primary" onclick="importWaybackSite()">⬇️ Import into Local `data/sites/`</button>
        </div>
        <div id="wbStatusMsg" style="margin-top:6px;color:#000080;font-weight:bold;"></div>
        <div class="cat-save"><button class="win-btn primary save-sec" data-save="global" onclick="saveFromSection(this)" title="Save this category. RetroWeb keeps one settings document, so this commits every pending change on the page.">💾 Save<span class="dot"></span></button><span class="cat-save-hint">saves every RetroWeb setting</span></div>
      </div>

      <div style="display:flex;gap:8px;flex:1;min-height:0;">
        <div style="flex:2;display:flex;flex-direction:column;min-height:0;">
          <strong>Discovered CDX Historical Snapshots</strong>
          <div class="bevel-in" style="flex:1;overflow:auto;margin-top:4px;">
            <table class="win-table">
              <thead><tr><th>Timestamp</th><th>Original URL</th><th>MIME</th><th>Action</th></tr></thead>
              <tbody id="cdxTableBody">
                <tr><td colspan="4">Enter a domain above and click <b>Scan CDX Index</b> to preview archived 1990s files, or click <b>Import</b> directly.</td></tr>
              </tbody>
            </table>
          </div>
        </div>

        <div style="flex:1;display:flex;flex-direction:column;min-height:0;">
          <div style="display:flex;justify-content:space-between;align-items:center;">
            <strong>Cached Wayback Domains on Disk</strong>
            <button class="win-btn" onclick="clearDiskCache()">🧹 Clear Cache</button>
          </div>
          <div class="bevel-in" style="flex:1;overflow:auto;margin-top:4px;">
            <table class="win-table">
              <thead><tr><th>Domain</th><th>Era</th><th>Files</th><th>Fork</th></tr></thead>
              <tbody id="cachedDomainsBody"></tbody>
            </table>
          </div>
        </div>
      </div>
    </div>
  </div>

  <!-- TAB 5: PROXY CONFIG, STARTPAGES, DOMAIN RULES & VINTAGE SETUP -->
  <div id="tab-control" class="panel">
    <div class="studio-body" style="flex-direction:column;">
      <div class="stat-grid" id="telemetryGrid"></div>

      <div style="display:grid;grid-template-columns:repeat(auto-fit, minmax(340px, 1fr));gap:8px;">
        <div class="groupbox">
          <h3>⚙️ Proxy Pipeline Order &amp; Startpages</h3>
          <div style="margin-bottom:6px;">
            <label>Default modem profile:
              <select id="cfgModemProfile">
                <option value="unlimited">Unlimited (LAN / T3)</option>
                <option value="isdn_128k">ISDN 128 kbps</option>
                <option value="v90_56k">56k V.90 Modem</option>
                <option value="v34_33k">33.6k V.34+</option>
                <option value="v34_28k">28.8k V.34</option>
                <option value="v32_14k">14.4k V.32bis</option>
                <option value="bell_9600">9600 Baud</option>
              </select>
            </label>
          </div>
          <label><input type="checkbox" id="cfgRetroServicesOnly"> Retro services only (block general Internet and LAN access)</label>
          <div><label><input type="checkbox" id="cfgPppExternalMail"> Allow external e-mail servers over PPP</label></div>
          <div><label><input type="checkbox" id="cfgPppExternalMessenger"> Allow external messenger servers over PPP</label></div>
          <div style="font-size:11px;margin:4px 0 8px;">Keep original providers local; other servers use the configured Internet/SOCKS route. Retro services only overrides both options. Reconnect PPP after changing them.</div>
          <div style="margin-bottom:6px;">
            <strong>Emulated 1990s Startpages &amp; Webmail:</strong>
            <div style="display:flex;gap:10px;flex-wrap:wrap;margin-top:4px;">
              <label><input type="checkbox" class="sp-chk" value="msn" checked> msn.com</label>
              <label><input type="checkbox" class="sp-chk" value="hotmail" checked> hotmail.com</label>
              <label><input type="checkbox" class="sp-chk" value="yahoo" checked> yahoo.com</label>
              <label><input type="checkbox" class="sp-chk" value="google" checked> google.com</label>
              <label><input type="checkbox" class="sp-chk" value="prodigy" checked> prodigy.com</label>
              <label><input type="checkbox" class="sp-chk" value="aol" checked> aol.com</label>
              <label><input type="checkbox" class="sp-chk" value="mindspring" checked> mindspring.com</label>
              <label><input type="checkbox" class="sp-chk" value="netscape" checked> home.netscape.com</label>
            </div>
          </div>
          <div style="margin-bottom:6px;">
            <label style="display:block;font-weight:bold;margin-bottom:2px;">Configurable Proxy Pipeline Order (comma-separated):</label>
            <input type="text" id="cfgPipelineOrder" value="local_cache, real_protoweb, archive_org, browservice, raw_live" style="width:100%;font-family:monospace;font-size:11px;">
          </div>
          <div style="display:grid;grid-template-columns:1fr 1fr;gap:6px;align-items:center;">
            <label>Default Startpage:
              <select id="cfgDefaultStartpage">
                <option value="http://www.msn.com/">http://www.msn.com/</option>
                <option value="http://www.hotmail.com/">http://www.hotmail.com/</option>
                <option value="http://www.yahoo.com/">http://www.yahoo.com/</option>
                <option value="http://www.google.com/">http://www.google.com/</option>
                <option value="http://www.prodigy.com/">http://www.prodigy.com/</option>
                <option value="http://www.aol.com/">http://www.aol.com/</option>
                <option value="http://www.mindspring.com/">http://www.mindspring.com/</option>
                <option value="http://home.netscape.com/">http://home.netscape.com/</option>
              </select>
            </label>
            <label>ProtoWeb Proxy: <input type="text" id="cfgProtowebProxy" value="wayback.protoweb.org:7851" size="21"></label>
            <label><input type="checkbox" id="cfgProtoSearch" checked> Include ProtoWeb search results</label>
            <label><input type="checkbox" id="cfgBrowservice" checked> Enable Browservice (Proxy Port :88)</label>
            <label>Weather City: <input type="text" id="cfgWeatherCity" value="" placeholder="(from visitor IP)" size="18"></label>
            <label><input type="checkbox" id="cfgWeatherFromIp" checked> Detect the weather location from each visitor's IP address</label>
            <label><input type="checkbox" id="cfgTrustForwarded" checked> Trust CF-Connecting-IP / X-Forwarded-For (leave on behind cloudflared or any proxy)</label>
            <label><input type="checkbox" id="cfgHttpsMitm"> Intercept HTTPS via RetroWeb CA (clients must import it)</label>
            <label title="Enabled by default for vintage-client compatibility. SSLv3 is obsolete and vulnerable to POODLE; use only on an isolated retro LAN."><input type="checkbox" id="cfgHttpsSslv3"> SSLv3 compatibility (default for Win 3.11 / IE 5; unsafe outside isolated networks)</label>
            <label title="Use ONLY on an isolated retro LAN. 40-bit export SSL and the legacy SSL implementation are insecure and may expose this proxy to attacks."><input type="checkbox" id="cfgHttpsExport40"> Enable 40-bit SSLv3 export ciphers (very unsafe; default on)</label>
          </div>
          <div style="font-size:11px;margin-top:4px;">When enabled, search terms are sent to the configured ProtoWeb proxy and its Comet search service. Disable this to search without sending terms to ProtoWeb.</div>
          <div style="margin-top:8px;display:flex;gap:8px;align-items:center;">
            <label>Admin password/token: <input type="password" id="adminTokenInput" placeholder="Enter admin token" size="18" autocomplete="off" onkeydown="if(event.key === 'Enter'){event.preventDefault();applyAdminToken();}"></label>
            <button class="win-btn" type="button" onclick="applyAdminToken()">Apply</button>
            <button class="win-btn" type="button" onclick="lockSettings()">🔒 Lock settings</button>
          </div>
          <div style="margin-top:8px;display:flex;gap:8px;align-items:center;flex-wrap:wrap;">
            <span id="adminStateLabel" style="font-size:11px;">Admin password: &mdash;</span>
            <input type="password" id="newAdminTokenInput" placeholder="new admin password" size="20" autocomplete="off">
            <button class="win-btn" type="button" onclick="saveAdminPassword()">Set password</button>
            <button class="win-btn" type="button" onclick="clearAdminPassword()">Remove</button>
          </div>
          <div id="noPassWarning" style="display:none;font-size:11px;margin-top:6px;padding:6px 8px;border:1px solid #b08000;background:#fff8e0;">
            No admin password is configured, so there is nothing to ask for and these tabs open straight away.
            Use <b>Set password</b> above to choose one &mdash; it takes effect immediately, and the gateway asks for it before these tabs open.
          </div>
          <div style="font-size:11px;margin-top:4px;">The settings are reachable from the local network only. When a password is configured, the browser asks for it before the settings tabs open &mdash; nothing is stored in the browser, so every reload asks again. Typing it in the field above has the same effect. Neither one <b>sets</b> the password: that lives in the RetroWeb config file.</div>
          <div class="cat-save"><button class="win-btn primary save-sec" data-save="global" onclick="saveFromSection(this)" title="Save this category. RetroWeb keeps one settings document, so this commits every pending change on the page.">💾 Save<span class="dot"></span></button><span class="cat-save-hint">saves every RetroWeb setting</span></div>
        </div>

        <div class="groupbox">
          <h3>🖥️ Vintage PC Proxy (:8080), Browservice (:88) &amp; Mail Servers</h3>
          <div style="background:#fff;padding:6px;border:1px solid #808080;font-size:12px;line-height:1.45;">
            <div><strong>HTTP &amp; FTP Proxy:</strong> <code id="setupHostHttp">127.0.0.1</code> : <code id="setupPortHttp">8080</code> <span id="setupHostFtp" style="display:none;"></span><span id="setupPortFtp" style="display:none;"></span></div>
            <div><strong>HTTPS setup:</strong> <a href="/__retroweb__/ca">Download RetroWeb CA certificate</a> — install into the client’s Trusted Root store before enabling interception.</div>
            <div><strong>Browservice Live Port:</strong> <code>http://&lt;any-site&gt;:88/</code> <i>(proxy-only, not exposed on LAN)</i> — <span id="bvRuntimeLabel">auto</span></div>
            <div><strong>SMTP / POP3 / IMAP4:</strong> <code id="mailPortsLabel">SMTP :2525 | POP3 :1110 | IMAP4 :1143</code></div>
            <div><strong>Webmail Sign-Up:</strong> <a href="#" onclick="event.preventDefault();navigateTo('http://www.hotmail.com/signup')">@hotmail.com</a> &middot; <a href="#" onclick="event.preventDefault();navigateTo('http://www.aol.com/netmail/signup')">@aol.com</a> &middot; <a href="#" onclick="event.preventDefault();navigateTo('http://www.prodigy.com/mail/signup')">@prodigy.net</a> &middot; <a href="#" onclick="event.preventDefault();navigateTo('http://www.mindspring.com/mail/signup')">@mindspring.com</a></div>
            <div><strong>Startpages:</strong> <code>www.msn.com</code> &middot; <code>www.yahoo.com</code> &middot; <code>www.google.com</code> &middot; <code>www.prodigy.com</code> &middot; <code>www.aol.com</code> &middot; <code>www.mindspring.com</code> &middot; <code>home.netscape.com</code></div>
            <div style="margin-top:4px;font-size:11px;color:#333;">
              CLI Test: <code id="setupCurlCmd">curl -x http://127.0.0.1:8080 http://www.mindspring.com/</code>
            </div>
            <div id="mailAccountsLabel" style="margin-top:4px;font-size:11px;color:#003366;"></div>
          </div>
          <div class="cat-save"><button class="win-btn primary save-sec" data-save="global" onclick="saveFromSection(this)" title="Save this category. RetroWeb keeps one settings document, so this commits every pending change on the page.">💾 Save<span class="dot"></span></button><span class="cat-save-hint">saves every RetroWeb setting</span></div>
        </div>
      </div>

      <div class="groupbox">
        <h3>🤖 MSN, AIM &amp; E-mail Chatbots</h3>
        <div style="font-size:11px;margin-bottom:6px;">If your server has an admin token, enter it in the Admin password/token field above and click <b>Show chatbots</b> or <b>Refresh</b>. Your bots are hidden until authorized; entering the token does not create or remove them.</div>
        <div style="display:flex;gap:8px;align-items:end;flex-wrap:wrap;">
          <label>Bot e-mail:<br><input id="botEmail" type="email" placeholder="bot@hotmail.com" size="26"></label>
          <label>Chat Completions LLM URL:<br><input id="botUrl" type="text" value="http://localhost:5001" size="34"></label>
          <label>Model (optional):<br><input id="botModel" type="text" placeholder="leave blank if not required" size="25"></label>
          <label>API key (optional):<br><input id="botApiKey" type="password" autocomplete="new-password" size="20" placeholder="No key configured"></label>
          <button type="button" class="win-btn" onclick="openBotAdvanced()">Advanced...</button>
          <label><input id="botClearKey" type="checkbox"> Clear API key on save</label>
          <button class="win-btn primary" onclick="saveBot()">Add / Update Bot</button>
          <button class="win-btn" onclick="loadBots()">Refresh</button>
        </div>
        <div style="font-size:11px;margin:6px 0;"><b>AIM:</b> Bots can also be messaged from AIM. An AOL bot such as <code>alice@aol.com</code> normally uses <code>alice</code> (also <code>alice@aim.com</code>). A Hotmail/MSN bot such as <code>helper@hotmail.com</code> normally uses <code>helperMSN</code>; <code>helper-msn</code> also works if the AIM client accepts hyphens. The built-in echo bot is <code>echo</code>. Existing aliases are kept, and name collisions may require a different alias. Run <code>aim-names</code> with your RetroWeb configuration to see the exact names.</div>
        <div style="margin:8px 0;"><label>Optional character card (PNG): <input id="botCard" type="file" accept=".png,image/png"></label> <span style="font-size:11px;">Choose a card before saving, or upload one to an existing bot below.</span></div>
        <div style="font-size:11px;margin:5px 0;">The URL is reached from the RetroWeb host. Messages and character context are sent to that service. PNG cards include character details and their embedded lorebook; greetings are context, not sent automatically. Histories are temporary. Card images are not MSN display pictures.</div>
        <div id="botAdvanced" class="lock-screen" role="dialog" aria-modal="true" aria-labelledby="botAdvancedTitle" style="display:none;background:rgba(0,0,0,.35);z-index:490"><div class="lock-card" style="width:540px;max-height:90vh;display:flex;flex-direction:column"><div class="lock-bar" id="botAdvancedTitle" style="display:flex;justify-content:space-between;align-items:center">Advanced chatbot settings<button class="win-btn" onclick="closeBotAdvanced(false)">X</button></div><div class="lock-body" style="overflow:auto"><p style="margin-top:0">Leave fields blank to use provider defaults. Only populated fields are sent.</p><fieldset><legend>Chat Completions</legend><div style="display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:7px"><label>Temperature<br><input type="number" data-bot-sampler="temperature" step="any" style="width:95%"></label><label>Top-P<br><input type="number" data-bot-sampler="top_p" step="any" style="width:95%"></label><label>Presence penalty<br><input type="number" data-bot-sampler="presence_penalty" step="any" style="width:95%"></label><label>Frequency penalty<br><input type="number" data-bot-sampler="frequency_penalty" step="any" style="width:95%"></label><label>Max tokens<br><input type="number" data-bot-sampler="max_tokens" step="1" style="width:95%"></label><label>Max completion tokens<br><input type="number" data-bot-sampler="max_completion_tokens" step="1" style="width:95%"></label><label>Seed<br><input type="number" data-bot-sampler="seed" step="1" style="width:95%"></label></div><label>Stop sequences (one per line)<br><textarea data-bot-sampler="stop" rows="2" style="width:95%"></textarea></label></fieldset><fieldset><legend>KoboldCpp / compatible backend extensions</legend><div style="display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:7px"><label>Top-K<br><input type="number" data-bot-sampler="top_k" step="1" style="width:95%"></label><label>Min-P<br><input type="number" data-bot-sampler="min_p" step="any" style="width:95%"></label><label>Top-A<br><input type="number" data-bot-sampler="top_a" step="any" style="width:95%"></label><label>Repetition penalty<br><input type="number" data-bot-sampler="rep_pen" step="any" style="width:95%"></label><label>Repetition range<br><input type="number" data-bot-sampler="rep_pen_range" step="1" style="width:95%"></label><label>Typical sampling<br><input type="number" data-bot-sampler="typical" step="any" style="width:95%"></label><label>Tail free sampling<br><input type="number" data-bot-sampler="tfs" step="any" style="width:95%"></label><label>Dynamic temperature range<br><input type="number" data-bot-sampler="dynatemp_range" step="any" style="width:95%"></label><label>Dynamic temperature exponent<br><input type="number" data-bot-sampler="dynatemp_exponent" step="any" style="width:95%"></label><label>Smoothing factor<br><input type="number" data-bot-sampler="smoothing_factor" step="any" style="width:95%"></label><label>Mirostat mode<br><input type="number" data-bot-sampler="mirostat" step="1" style="width:95%"></label><label>Mirostat tau<br><input type="number" data-bot-sampler="mirostat_tau" step="any" style="width:95%"></label><label>Mirostat eta<br><input type="number" data-bot-sampler="mirostat_eta" step="any" style="width:95%"></label><label>DRY multiplier<br><input type="number" data-bot-sampler="dry_multiplier" step="any" style="width:95%"></label><label>DRY base<br><input type="number" data-bot-sampler="dry_base" step="any" style="width:95%"></label><label>DRY allowed length<br><input type="number" data-bot-sampler="dry_allowed_length" step="1" style="width:95%"></label><label>DRY penalty range<br><input type="number" data-bot-sampler="dry_penalty_last_n" step="1" style="width:95%"></label><label>XTC threshold<br><input type="number" data-bot-sampler="xtc_threshold" step="any" style="width:95%"></label><label>XTC probability<br><input type="number" data-bot-sampler="xtc_probability" step="any" style="width:95%"></label><label>Top N-Sigma<br><input type="number" data-bot-sampler="nsigma" step="any" style="width:95%"></label><label>Context length<br><input type="number" data-bot-sampler="max_context_length" step="1" style="width:95%"></label></div><label>Banned phrases (one per line)<br><textarea data-bot-sampler="banned_tokens" rows="4" style="width:95%"></textarea></label></fieldset></div><div class="lock-body" style="display:flex;gap:8px;justify-content:flex-end"><button class="win-btn" onclick="document.querySelectorAll('[data-bot-sampler]').forEach(e=>e.value='')">Reset all</button><button class="win-btn primary" onclick="closeBotAdvanced(true)">OK</button><button class="win-btn" onclick="closeBotAdvanced(false)">Cancel</button></div></div></div>
        <div id="botNotice" style="font-size:11px;color:#8b2800;white-space:pre-wrap;"></div>
        <div id="botList" style="font-size:12px;" aria-live="polite"></div>
      </div>

      <div class="groupbox">
        <h3>📞 Virtual Hayes Modem</h3>
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:6px;align-items:center;">
          <label><input type="checkbox" id="cfgModemEnabled"> Enable serial modem (applies live)</label>
          <label>Serial device: <input type="text" id="cfgModemPort" list="modemPortList" placeholder="COM3 or /dev/ttyUSB0" style="width:190px;"><datalist id="modemPortList"></datalist></label>
          <label><input type="checkbox" id="cfgModemSound" checked> Play dial-up sound on server before connecting</label>
          <label>Serial baud: <input type="number" id="cfgModemBaud" min="1200" max="921600" value="115200" style="width:95px;"></label>
          <label>Shaped PPP line: <select id="cfgModemLinkProfile"><option value="v90_56k">56k V.90 (~46.4k down / 32k up)</option><option value="v34_33k">33.6k V.34</option><option value="v34_28k">28.8k V.34</option><option value="v32_14k">14.4k V.32bis</option><option value="bell_9600">9.6k V.32</option><option value="isdn_128k">128k ISDN</option></select></label>
        </div>
        <button class="win-btn" style="margin-top:6px;" onclick="document.getElementById('phoneDirectory').scrollIntoView({behavior:'smooth'})">📞 Manage Phone Numbers</button>
        <div style="font-size:11px;color:#333;margin-top:3px;">Serial baud is the local port speed, not modem line speed. The PPP line selector sets dial 1, dial 3 and answer mode; 56k is the default. The selected profile automatically models latency and retries. Built-in PPP: dial 1 is shaped with RetroWeb routing, dial 2 is unshaped, dial 3 is shaped raw network access, and dial 4 is unshaped raw network access; both raw options bypass RetroWeb interception. Direct :88 viewport connections on routed PPP bypass line simulation; DNS and normal traffic remain shaped. A browser using an explicit HTTP proxy does not use the :88 fast lane. Other numbers use configured custom routes or the unassigned serial number fallback below. Custom routes bridge to a Telnet server or host program (not PPP).</div>
        <div class="cat-save"><button class="win-btn primary save-sec" data-save="global" onclick="saveFromSection(this)" title="Save this category. RetroWeb keeps one settings document, so this commits every pending change on the page.">💾 Save<span class="dot"></span></button><span class="cat-save-hint">saves every RetroWeb setting</span></div>
      </div>

      <div id="phoneDirectory" class="groupbox">
        <h3>📞 Phone Numbers</h3>
        <p>Assign a number to a Telnet BBS, SIP call, serial modem or host program. Dial it using your normal modem software, for example <b>ATDT5551234</b>.</p>
        <p>Built-in numbers: <b>1</b> shaped Internet, <b>2</b> unshaped Internet, <b>3</b> shaped direct network, <b>4</b> unshaped direct network, <b>5</b> RetroWeb BBS (also 202-555-0144).</p>
        <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(200px,1fr));gap:8px;margin-bottom:8px;">
          <label>Unassigned serial numbers map to<br><input id="cfgSerialFallback" type="text" maxlength="64" placeholder="Leave empty to reject" style="width:100%"></label>
          <label>Unassigned SIP numbers map to<br><input id="cfgSipFallback" type="text" maxlength="64" placeholder="Leave empty to reject" style="width:100%"></label>
        </div>
        <p>Enter a built-in or configured phone number, or leave empty to reject unassigned calls (NO CARRIER on serial, 404 on SIP). Existing number mappings always take priority; an unconfigured fallback destination also rejects the call.</p>
        <div style="overflow:auto;"><table class="win-table"><thead><tr><th>Number</th><th>Name</th><th>Destination</th><th>Address / Command</th><th>Actions</th></tr></thead><tbody id="phoneRoutesBody"></tbody></table></div>
        <div class="cat-save"><button class="win-btn primary save-sec" data-save="global" onclick="saveFromSection(this)" title="Save this category. RetroWeb keeps one settings document, so this commits every pending change on the page.">💾 Save<span class="dot"></span></button><span class="cat-save-hint">saves every RetroWeb setting</span></div>
      </div>
      <div class="groupbox" style="max-width:850px;">
        <h3 id="phoneFormTitle">Add a phone number</h3>
        <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(200px,1fr));gap:8px;">
          <label>Phone number<br><input id="phoneNumber" type="text" inputmode="numeric" placeholder="5551234" maxlength="64" style="width:100%"></label>
          <label>Name (optional)<br><input id="phoneLabel" type="text" placeholder="My favorite BBS" maxlength="120" style="width:100%"></label>
          <label>Destination type<br><select id="phoneType" onchange="updatePhoneType()" style="width:100%"><option value="telnet">Telnet server</option><option value="sip">SIP call (VoIP)</option><option value="serial">Serial modem (incoming calls)</option><option value="console">Interactive console (Windows / Linux)</option><option value="program">Host program (legacy pipes)</option></select></label>
          <label id="phoneTargetLabel">Telnet host and port<br><input id="phoneTarget" type="text" placeholder="bbs.example.org:23" maxlength="4096" style="width:100%"></label>
        </div>
        <div id="phoneSipWrap" style="display:none;margin-top:8px;border:1px solid #bbb;padding:8px;">
          <div style="font-size:11px;color:#333;margin-bottom:6px;">Provider account used for this number &mdash; each number can use a different provider, so every destination goes out through the cheapest one. Leave empty to dial through the first enabled external SIP line. Passwords are never shown; leave the password blank to keep the stored one.</div>
          <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(200px,1fr));gap:8px;">
            <label>Provider server (host[:port])<br><input id="phoneTrunkServer" type="text" maxlength="256" placeholder="sip.example.org" style="width:100%"></label>
            <label>Account user<br><input id="phoneTrunkUser" type="text" maxlength="120" placeholder="account123" style="width:100%"></label>
            <label>Password<br><input id="phoneTrunkPass" type="text" maxlength="256" style="width:100%"></label>
            <label>Domain (empty = from server)<br><input id="phoneTrunkRealm" type="text" maxlength="256" style="width:100%"></label>
            <label>MLPPP links (empty = client-managed)<br><input id="phoneMultilink" type="number" min="1" max="8" step="1" placeholder="Automatic / client" style="width:100%"></label>
            <label>Modem mode for this number<br><select id="phoneModemMode" style="width:100%">
              <option value="auto">Automatic - RetroWeb Native, then V.92 / V.90 / V.34 and below</option>
              <option value="v92_56k">Up to 56000 (V.92) - conventional fallback, no Native probe</option>
              <option value="v90_56k">Up to 56000 (V.90) - transparent digital path</option>
              <option value="v34_33600">Up to 33600 (V.34) - needs a clean, low-loss path</option>
              <option value="v34_28800">Up to 28800 (V.34)</option>
              <option value="v34_19200">Up to 19200 (V.34) - the reliable choice over a provider</option>
              <option value="v32_14400">Up to 14400 (V.32bis)</option>
              <option value="v22_9600">Up to 9600 (V.32)</option>
              <option value="v22_4800">Up to 4800 (V.22)</option>
              <option value="v22_2400">Up to 2400 (V.22bis)</option>
              <option value="v22_1200">Up to 1200 (V.22)</option>
              <option value="v21_300">300 (V.21)</option>
            <option value="retroweb">RetroWeb Native</option>
</select></label>
            <div style="font-size:10px;color:#555;grid-column:1/-1;">56k requires unchanged G.711 codewords end to end; a SIP provider can carry them if it does not transcode or alter gain. Automatic first detects RetroWeb Native, then offers V.92, V.90 and conventional fallback during negotiation. If PCM training fails on a provider, choose V.34 (33600 or 19200). Inbound rates and modulation offers are configured below.</div>
          </div>
        </div>
        <div id="phoneHelp" style="font-size:11px;color:#333;margin:8px 0;"></div>
        <button class="win-btn primary" onclick="savePhoneRoute()">💾 Save number</button>
        <button class="win-btn" onclick="clearPhoneForm()">Clear</button>
        <div style="font-size:11px;margin-top:8px;">Changes restart the virtual modem and disconnect an active call. Telnet is unencrypted. Programs run on the RetroWeb host with its permissions. Select interactive console for programs that need a terminal.</div>
      </div>

      <div class="groupbox">
        <h3>☎️ SIP Dial-Up Gateway</h3>
        <div style="font-size:11px;color:#333;margin-bottom:6px;">
          Two ways to carry dial-up over SIP, both answered by the modem DSP.
          <b>Inbound server:</b> analog telephone adapters (a Linksys PAP2T-NA for example)
          register here and dial the internal numbers &mdash; point the adapter's SIP server at
          this host. <b>External lines:</b> RetroWeb registers an account at a SIP provider and
          the attached internal number answers calls that reach the account, so the line becomes a
          real modem on that account. To reach a real PC, create a Serial modem destination in Phone Numbers above, then attach its internal number here.
        </div>
        <div style="display:grid;grid-template-columns:1fr 1fr;gap:6px;align-items:center;">
          <label><input type="checkbox" id="cfgSipEnabled"> Enable inbound SIP server (applies live)</label>
          <label>Listen address: <input type="text" id="cfgSipBind" placeholder="0.0.0.0:5060" style="width:170px;"></label>
          <label title="The address carried in SDP and Contact. Leave empty to discover it; behind NAT put the public IP here.">Public IP (empty = auto): <input type="text" id="cfgSipAdvertise" placeholder="203.0.113.5" style="width:130px;"></label>
          <label>Realm: <input type="text" id="cfgSipRealm" placeholder="retroweb" style="width:130px;"></label>
          <label>RTP ports from <input type="number" id="cfgSipRtpStart" min="1024" max="65535" style="width:82px;"> to <input type="number" id="cfgSipRtpEnd" min="1024" max="65535" style="width:82px;"></label>
          <label>Ring timeout (s): <input type="number" id="cfgSipRing" min="5" max="600" style="width:80px;"></label>
          <label><input type="checkbox" id="cfgSipTcp"> Accept SIP over TCP as well</label>
          <label title="Learn the validated incoming RTP address and port for callers behind NAT or VPNs."><input type="checkbox" id="cfgSipNat" checked> NAT traversal (symmetric RTP)</label>
        </div>
        <div style="margin-top:8px;">
          <strong>Adapter accounts (digest authentication &mdash; an empty list accepts everyone):</strong>
          <div class="bevel-in" style="max-height:110px;overflow:auto;margin:4px 0;">
            <table class="win-table"><thead><tr><th>User</th><th>Password</th><th>Action</th></tr></thead><tbody id="sipAccountsBody"></tbody></table>
          </div>
          <div style="font-size:11px;margin:4px 0;">Cisco SPA / Linksys PAP2T: use Provision Line 1 for automatic setup, or Recommended settings for manual setup on any ATA. The XML sets only Line 1. Keep private links secret.</div>
          <div id="ataGenericProfile" style="display:none;margin:4px 0;"><button class="win-btn" onclick="showAtaProfile('/_ata/provision/default.xml')">Generic Line 1 provisioning URL</button> <button class="win-btn" onclick="showAtaRecommendedSettings()">Recommended settings</button></div>
          <div class="bevel-in" id="ataRecommendedBox" style="display:none;padding:6px;margin:4px 0;">
            <h4 style="margin:0 0 4px;">Recommended ATA settings (manual setup)</h4>
            <div style="font-size:11px;margin:4px 0;">Apply these to the line connected to your modem. Names vary by model; use the equivalent settings where available. Values reflect the saved RetroWeb SIP settings. Save changes and reopen this guide to update them.</div>
            <table class="win-table"><thead><tr><th>Setting</th><th>Recommended value</th></tr></thead><tbody id="ataRecommendedBody"></tbody></table>
            <div style="font-size:11px;margin:4px 0;">Use a higher jitter buffer if latency varies or the modem drops carrier. The dial plan uses Cisco/Linksys syntax and accepts any non-empty number, including one-digit extensions. On other ATAs use the equivalent digit-passing rule. Do not change unrelated lines.</div>
            <button type="button" class="win-btn" onclick="closeAtaRecommendedSettings()">Close</button>
          </div>
          <div class="bevel-in" id="ataProfileBox" style="display:none;padding:6px;margin:4px 0;">
            <label>ATA Profile Rule (copy into the adapter)<br><input id="ataProfileUrl" type="text" readonly autocomplete="off" style="width:100%;" onclick="this.select()"></label>
            <div style="font-size:11px;margin:3px 0;">Private URLs can be used remotely; treat them like passwords. Plain HTTP is unencrypted, so use HTTPS or a trusted network/VPN. Enable the SIP server before dialing.</div>
            <button type="button" class="win-btn" onclick="document.getElementById('ataProfileBox').style.display='none';document.getElementById('ataProfileUrl').value=''">Close</button>
          </div>
          <div style="display:flex;gap:6px;align-items:end;flex-wrap:wrap;">
            <label>User<br><input id="sipAccountUser" type="text" maxlength="120" style="width:150px;"></label>
            <label>Password<br><input id="sipAccountPass" type="text" maxlength="256" style="width:150px;"></label>
            <button class="win-btn" onclick="addSipAccount()">+ Add account</button>
          </div>
        </div>
        <div style="margin-top:8px;">
          <strong>External SIP lines (the account’s phone number reaches its destination):</strong>
          <div style="font-size:11px;color:#333;">Passwords are never shown. Leave a password field blank to keep the stored password.</div>
          <div class="bevel-in" style="max-height:130px;overflow:auto;margin:4px 0;">
            <table class="win-table"><thead><tr><th>On</th><th>Name</th><th>Provider</th><th>Account</th><th>Destination</th><th>State</th><th>Actions</th></tr></thead><tbody id="sipLinesBody"></tbody></table>
          </div>
          <h4 id="sipLineFormTitle" style="margin:6px 0 2px;">Add an external SIP line</h4>
          <div style="display:grid;grid-template-columns:repeat(auto-fit,minmax(185px,1fr));gap:8px;">
            <label>Name<br><input id="sipLineLabel" type="text" maxlength="120" placeholder="Home line" style="width:100%;"></label>
            <label>Provider server (host[:port])<br><input id="sipLineServer" type="text" maxlength="256" placeholder="sipgate.de" style="width:100%;"></label>
            <label>Account user<br><input id="sipLineUser" type="text" maxlength="120" placeholder="1234567" style="width:100%;"></label>
            <label>Password<br><input id="sipLinePass" type="text" maxlength="256" style="width:100%;"></label>
            <label>Domain (empty = from server)<br><input id="sipLineRealm" type="text" maxlength="256" style="width:100%;"></label>
            <label title="The internal number whose service answers: 1–5 or any phone-book number, including a serial modem extension. Previously configured direct serial ports also still work."><br>Attached number<br><input id="sipLineNumber" type="text" maxlength="256" placeholder="2, 5 or 1337" style="width:100%;"></label>
            <label>Public IP (empty = auto)<br><input id="sipLineAdvertise" type="text" maxlength="64" style="width:100%;"></label>
            <label title="REGISTER renews the provider registration; OPTIONS maintains the signalling path without renewing it.">Keep-alive method<br><select id="sipLineKeepaliveMethod" style="width:100%;"><option value="register" selected>REGISTER (recommended)</option><option value="options">OPTIONS</option><option value="disabled">Disabled</option></select></label>
            <label>Keep-alive interval (seconds)<br><input id="sipLineKeepaliveSeconds" type="number" min="0" max="300" value="60" style="width:100%;"></label>
            <label>Registration expiry (seconds)<br><input id="sipLineRegistrationSeconds" type="number" min="60" max="86400" value="300" style="width:100%;"></label>
            <label>Registration refresh (seconds)<br><input id="sipLineRefreshSeconds" type="number" min="30" max="86400" value="280" style="width:100%;"></label>
            <label style="align-self:end;"><input type="checkbox" id="sipLineRegister" checked> REGISTER with the provider</label>
            <label style="align-self:end;"><input type="checkbox" id="sipLineEnabled" checked> Line enabled</label>
          </div>
          <div style="margin:6px 0;">
            <button class="win-btn primary" onclick="saveSipLine()">💾 Save line</button>
            <button class="win-btn" onclick="clearSipLineForm()">Clear</button>
          </div>
        </div>
        <div style="margin-top:8px;">
          <strong>Modem DSP (the tones both SIP versions answer with):</strong>
          <div style="display:grid;grid-template-columns:1fr 1fr;gap:6px;align-items:center;">
            <label><input type="checkbox" id="cfgDspEnabled" checked> Enable the modem DSP</label>
            <label><input type="checkbox" id="cfgDspAlaw"> Use A-law instead of mu-law</label>
            <label>Max downstream (bps): <input type="number" id="cfgDspMaxDown" min="0" max="56000" style="width:90px;"></label>
            <label>Max upstream (bps): <input type="number" id="cfgDspMaxUp" min="0" max="48000" style="width:90px;"></label>
            <label>PCM modem modes: <select id="cfgDspPcm" onchange="setDspPcmCeilings()"><option value="0">Conventional (V.34 and below)</option><option value="16">V.90 (56k)</option><option value="48">V.92 / V.90 (56k)</option></select></label>
            <label title="1000 is unity gain. For incoming and conventional outgoing calls. Raise this when the far end's tones arrive too quiet and the handshake fails with NO CARRIER.">Receive gain (‰): <input type="number" id="cfgDspRxGain" min="100" max="4000" style="width:90px;"></label>
            <label title="For outgoing calls offering V.90/V.92 only. 1000 is unity (0 dB); adjust only if the path needs it.">Outbound PCM receive gain (‰): <input type="number" id="cfgDspPcmRxGain" min="100" max="4000" style="width:90px;"></label>
          </div>
        </div>
        <div style="margin-top:8px;display:flex;gap:8px;align-items:center;">
          <button class="win-btn primary" onclick="saveGlobalSettings()">💾 Save SIP Settings</button>
          <span style="font-size:11px;color:#333;">Saving applies live and restarts SIP; an active call is disconnected.</span>
        </div>
        <div id="sipStatusLine" style="font-size:11px;margin-top:6px;color:#003366;white-space:pre-wrap;"></div>
      </div>

      <div class="groupbox">
        <h3>🧭 Domain Routing Rules &amp; Yahoo! / Google Directory Entries</h3>
        <div style="display:flex;gap:6px;flex-wrap:wrap;margin-bottom:6px;">
          <input type="text" id="ruleDomain" placeholder="domain (e.g. www.cnet.com)" size="22">
          <select id="ruleMode">
            <option value="wayback">wayback</option>
            <option value="local">local</option>
            <option value="live">live (Browservice, then raw)</option>
            <option value="raw">raw (direct live; no Browservice)</option>
            <option value="map">map domain to another domain</option>
            <option value="block">block</option>
          </select>
          <input type="text" id="ruleTargetDomain" size="20" placeholder="Map to domain (map mode)" title="Destination DNS domain; matching subdomains map as well">
          <input type="text" id="ruleUpstreamIp" size="22" placeholder="Backend IP[:port] (optional)" title="Example: 192.168.1.20:8080 or [::1]:8080; keeps the requested Host and HTTPS SNI">
          <select id="ruleDockerSite" title="Optional managed Docker Compose site">
            <option value="">Auto: folder named for domain</option>
          </select>
          <input type="text" id="ruleEra" value="1997" size="7" placeholder="Era">
          <input type="text" id="ruleCat" value="Computers &amp; Internet" size="20" placeholder="Category">
          <input type="text" id="ruleTitle" placeholder="Directory Title" size="24">
          <button class="win-btn primary" onclick="addDomainRule()">+ Add / Update Rule</button>
        </div>
        <div style="font-size:11px;margin:3px 0 6px;">Map mode forwards to the target domain (including matching subdomains), using that domain for Host and HTTPS SNI; supported links and redirects are translated back. Backend accepts an IP or IP:port (for IPv6 use [address]:port). The requested domain is retained for Host and HTTPS SNI. Raw forwards requests directly; year ports and Docker-site overrides still take precedence.</div>
        <div style="font-size:11px;margin:3px 0 6px;">Compose projects live under <code>data/dockers/&lt;site-id&gt;/</code>. Leave Auto selected to match a folder named for the domain. Selected projects start on demand and are brought down after 10 minutes idle; files under each project's <code>data/</code> remain on disk.</div>
        <div class="bevel-in" style="max-height:175px;overflow:auto;">
          <table class="win-table">
            <thead><tr><th>Domain</th><th>Mode</th><th>Map to domain</th><th>Backend IP[:port]</th><th>Docker Site</th><th>Era</th><th>Category</th><th>Directory Title</th><th>Action</th></tr></thead>
            <tbody id="rulesTableBody"></tbody>
          </table>
        </div>
        <div class="cat-save"><button class="win-btn primary save-sec" data-save="global" onclick="saveFromSection(this)" title="Save this category. RetroWeb keeps one settings document, so this commits every pending change on the page.">💾 Save<span class="dot"></span></button><span class="cat-save-hint">saves every RetroWeb setting</span></div>
      </div>

      <div class="groupbox" style="margin-bottom:0;">
        <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:4px;">
          <h3 style="margin:0;">📡 Live Proxy Traffic Log</h3>
          <button class="win-btn" onclick="refreshStatus()">↻ Refresh</button>
        </div>
        <div class="bevel-in" style="max-height:180px;overflow:auto;">
          <table class="win-table">
            <thead><tr><th>#</th><th>Via</th><th>Method</th><th>Target URL</th><th>Source</th><th>Status</th><th>Size</th><th>Modem</th></tr></thead>
            <tbody id="logsTableBody"></tbody>
          </table>
        </div>
        <div class="cat-save"><button class="win-btn primary save-sec" data-save="global" onclick="saveFromSection(this)" title="Save this category. RetroWeb keeps one settings document, so this commits every pending change on the page.">💾 Save<span class="dot"></span></button><span class="cat-save-hint">saves every RetroWeb setting</span></div>
      </div>
    </div>
  </div>
</div>

<div id="lockScreen" class="lock-screen" style="display:none;">
  <div class="lock-card">
    <div class="lock-bar">&#128274; RetroWeb Settings</div>
    <div class="lock-body">
      <div style="margin-bottom:10px;">This gateway has an admin password. Enter it to open
        Proxy &amp; Vintage Setup, Site Manager, Feeds and Wayback. Retro Navigator keeps
        working without it.</div>
      <div style="margin-bottom:12px;color:#505050;">Nothing is remembered by the browser &mdash;
        the password is asked for again on every load.</div>
      <div style="display:flex;gap:6px;align-items:center;">
        <input type="password" id="lockTokenInput" size="24" autocomplete="off"
          onkeydown="if(event.key === 'Enter'){event.preventDefault();unlockSettings();}">
        <button class="win-btn primary" onclick="unlockSettings()">Unlock</button>
        <button class="win-btn" onclick="browseOnly()">Browse only</button>
      </div>
      <div id="lockMessage" style="margin-top:10px;min-height:14px;color:#900;font-size:11px;"></div>
    </div>
  </div>
</div>

<div id="toast" class="toast"></div>

<script>
/* Rewritten to 0 by the proxy for any socket outside the private ranges.
   Forwarded headers play no part in this: only the connected socket does. */
window.__retroweb_lan = 1;
const OFF_LAN = window.__retroweb_lan !== 1;
const OPERATOR_TABS = ['feeds', 'editor', 'wayback', 'control'];
/* studio_shell() sets this to 1 when the page arrived locked; the markup is
   already locked too, this only keeps the script and the bytes in step. */
window.__retroweb_locked = 0;
if (window.__retroweb_locked) document.documentElement.classList.add('settings-hidden');
let appStatus = null;
let feedData = null;
let selectedDomain = null;
let selectedFile = null;
let initialFrameSynced = false;
// Separate aggregate modem links for browsers sharing a network address.
if (!getCookie('rw_browser') && window.crypto && window.crypto.getRandomValues) {
  setCookie('rw_browser', Array.from(window.crypto.getRandomValues(new Uint8Array(16)), x => x.toString(16).padStart(2, '0')).join(''));
}
document.getElementById('modemSelect').value = getCookie('rw_modem') || '';
let editingPhone = null;
let editingSipLine = null;

function setCookie(name, val) {
  document.cookie = name + "=" + encodeURIComponent(val) + "; path=/; SameSite=Lax";
}
function getCookie(name) {
  const m = document.cookie.match(new RegExp("(^| )" + name + "=([^;]+)"));
  return m ? decodeURIComponent(m[2]) : null;
}
function showToast(msg) {
  const el = document.getElementById('toast');
  el.textContent = msg;
  el.style.display = 'block';
  clearTimeout(window.__toastT);
  window.__toastT = setTimeout(() => { el.style.display = 'none'; }, 2800);
}
function apiHeaders() {
  const h = { 'Content-Type': 'application/json' };
  const tok = (window.__adminToken || document.getElementById('adminTokenInput')?.value || '').trim();
  if (tok) h['X-Admin-Token'] = tok;
  return h;
}

function switchTab(name) {
  if (settingsLocked() && OPERATOR_TABS.includes(name)) {
    showGate(OFF_LAN
      ? 'The settings are only reachable from the local network this gateway sits on.'
      : '');
    return;
  }
  document.querySelectorAll('.panel').forEach(p => p.classList.remove('active'));
  document.getElementById('tab-' + name).classList.add('active');
  document.querySelectorAll('.top-tabs .win-btn[data-tab]').forEach(b => {
    b.classList.toggle('active', b.dataset.tab === name);
  });
  if (name === 'editor') loadSitesList();
  if (name === 'feeds') loadFeedsTab();
  if (name === 'wayback' || name === 'control') refreshStatus();
  if (name === 'control') loadBots();
}

function showSettingsButton(on) {
  const btn = document.getElementById('settingsLockBtn');
  if (btn) btn.style.display = on ? 'inline-block' : 'none';
}

/* The only route to the settings once they are locked, and it is opt-in: a
   visitor who just wants to browse never sees a password prompt. */
function openSettingsOrUnlock() {
  if (OFF_LAN) { showToast('Settings are LAN-only on this gateway.'); return; }
  if (settingsLocked()) showGate(''); else switchTab('control');
}

async function postAdminPassword(token, okMessage) {
  const res = await fetch('/_api/admin-token', {
    method: 'POST', headers: apiHeaders(), body: JSON.stringify({ token })
  });
  let r = {};
  try { r = await res.json(); } catch (_) {}
  if (!res.ok || !r.ok) { showToast((r && r.error) || 'Could not change the admin password'); return false; }
  showToast(okMessage);
  window.__adminToken = token;
  const field = document.getElementById('adminTokenInput');
  if (field && token) field.value = token;
  const fresh = document.getElementById('newAdminTokenInput');
  if (fresh) fresh.value = '';
  await refreshStatus();
  return true;
}

async function saveAdminPassword() {
  const tok = document.getElementById('newAdminTokenInput').value.trim();
  if (!tok) { showToast('Type the new admin password first'); return; }
  await postAdminPassword(tok, 'Admin password set. It will be asked for on the next load.');
}

async function clearAdminPassword() {
  if (!confirm('Remove the admin password? Anyone on this network could then open the settings without it.')) return;
  await postAdminPassword('', 'Admin password removed');
}

function settingsLocked() {
  return document.documentElement.classList.contains('settings-hidden');
}

function showGate(msg) {
  if (OFF_LAN) {
    showToast(msg || 'Settings are LAN-only on this gateway.');
    return;
  }
  const screen = document.getElementById('lockScreen');
  screen.style.display = 'flex';
  document.getElementById('lockMessage').textContent = msg || '';
  document.getElementById('lockTokenInput').focus();
}

function browseOnly() {
  document.getElementById('lockScreen').style.display = 'none';
  switchTab('browser');
}

function lockSettings(msg) {
  window.__adminToken = '';
  const field = document.getElementById('adminTokenInput');
  if (field) field.value = '';
  switchTab('browser');
  document.documentElement.classList.add('settings-hidden');
  showSettingsButton(true);
  showGate(msg || '');
}

/* The password is verified against a token-guarded endpoint rather than a
   dedicated one, so no new unauthenticated surface is added. */
async function unlockSettings() {
  const tok = document.getElementById('lockTokenInput').value.trim();
  const msg = document.getElementById('lockMessage');
  if (!tok) { msg.textContent = 'Type the admin password first.'; return; }
  msg.textContent = 'Checking...';
  try {
    const res = await fetch('/_api/bots', {
      headers: { 'Content-Type': 'application/json', 'X-Admin-Token': tok }
    });
    if (res.status === 401) { msg.textContent = 'That password was not accepted.'; document.getElementById('lockTokenInput').select(); return; }
    if (res.status === 404) { msg.textContent = 'The settings API is not reachable from here.'; return; }
    if (!res.ok) { msg.textContent = 'The gateway answered HTTP ' + res.status + '.'; return; }
    window.__adminToken = tok;
    document.getElementById('adminTokenInput').value = tok;
    document.documentElement.classList.remove('settings-hidden');
    showSettingsButton(false);
    document.getElementById('lockScreen').style.display = 'none';
    switchTab('control');
  } catch (error) {
    msg.textContent = 'Could not reach RetroWeb: ' + error;
  }
}

/* Typing the token into the Control tab field has to clear the gate too. */
async function applyAdminToken() {
  const tok = document.getElementById('adminTokenInput').value.trim();
  if (!tok) { window.__adminToken = ''; showToast('Admin token cleared'); return; }
  const res = await fetch('/_api/bots', {
    headers: { 'Content-Type': 'application/json', 'X-Admin-Token': tok }
  });
  if (!res.ok) { showToast('That admin token was not accepted'); return; }
  window.__adminToken = tok;
  document.documentElement.classList.remove('settings-hidden');
  await loadBots();
}

/* ── Retro Navigator Controls ── */
const frame = document.getElementById('retroFrame');
const throbber = document.getElementById('throbber');

function normalizeUserUrl(raw) {
  let u = (raw || '').trim();
  if (!u) return (appStatus?.settings?.default_startpage || 'http://www.msn.com/');
  if (u.startsWith('/_proxy/')) u = u.slice(8);
  if (u.startsWith('https://')) u = 'http://' + u.slice(8);
  if (!u.startsWith('http://') && !u.startsWith('ftp://')) {
    if (u.includes(' ') || !u.includes('.')) {
      return 'http://www.google.com/search?q=' + encodeURIComponent(u);
    }
    u = 'http://' + u;
  }
  try {
    const parsed = new URL(u);
    if (!parsed.pathname) u += '/';
  } catch (_) {}
  return u;
}

function navigateTo(rawUrl) {
  const clean = normalizeUserUrl(rawUrl);
  document.getElementById('urlInput').value = clean;
  throbber.classList.add('loading');
  document.getElementById('navStatusText').textContent = 'Connect: Contacting host ' + clean + '...';
  frame.src = '/_proxy/' + clean;
  switchTab('browser');
}

frame.addEventListener('load', () => {
  throbber.classList.remove('loading');
  try {
    const loc = frame.contentWindow.location.pathname + frame.contentWindow.location.search;
    if (loc.startsWith('/_proxy/')) {
      let actual = loc.slice(8);
      if (actual.startsWith('http:/') && !actual.startsWith('http://')) {
        actual = 'http://' + actual.replace(/^http:\/+/, '');
      }
      document.getElementById('urlInput').value = actual;
      try {
        const h = new URL(actual).host;
        document.getElementById('navCurrentHost').textContent = h;
      } catch (_) {}
    } else if (loc.startsWith('/__retroweb__/webmail/')) {
      const rest = loc.slice('/__retroweb__/webmail/'.length);
      const map = {
        hotmail: 'http://www.hotmail.com',
        aol: 'http://www.aol.com/netmail',
        prodigy: 'http://www.prodigy.com/mail',
        mindspring: 'http://www.mindspring.com/mail'
      };
      const slug = rest.split(/[/?]/)[0];
      const tail = rest.slice(slug.length) || '/';
      const mapped = (map[slug] || 'http://www.hotmail.com') + tail;
      document.getElementById('urlInput').value = mapped;
      document.getElementById('navCurrentHost').textContent = new URL(mapped).host;
    }
    const title = frame.contentDocument?.title;
    document.getElementById('navStatusText').textContent = title ? ('Document: Done — ' + title) : 'Document: Done';
  } catch (_) {
    document.getElementById('navStatusText').textContent = 'Document: Done';
  }
});

function navBack() { try { frame.contentWindow.history.back(); } catch (_) {} }
function navForward() { try { frame.contentWindow.history.forward(); } catch (_) {} }
function navReload() {
  throbber.classList.add('loading');
  try { frame.contentWindow.location.reload(); } catch (_) { frame.src = frame.src; }
}
function navStop() {
  throbber.classList.remove('loading');
  try { frame.contentWindow.stop(); } catch (_) {}
  document.getElementById('navStatusText').textContent = 'Transfer interrupted!';
}

function updateViewportStyle() {
  const sz = document.getElementById('screenSizeSelect').value;
  const crt = document.getElementById('crtToggle').checked;
  const wrap = document.getElementById('iframeWrap');
  wrap.classList.remove('vga-800', 'vga-640', 'crt');
  if (sz === '800') wrap.classList.add('vga-800');
  if (sz === '640') wrap.classList.add('vga-640');
  if (crt) wrap.classList.add('crt');
}

async function onQuickControlChange(modemOnly) {
  const modem = document.getElementById('modemSelect').value;
  const era = document.getElementById('eraSelect').value;
  const mode = document.getElementById('modeSelect').value;
  if (modem) setCookie('rw_modem', modem);
  else document.cookie = 'rw_modem=; path=/; Max-Age=0; SameSite=Lax';
  if (!modemOnly) {
    setCookie('rw_era', era);
    setCookie('rw_mode', mode);
  }
  if (!modemOnly && appStatus && appStatus.settings) {
    appStatus.settings.auto_era = era === 'auto';
    if (era !== 'auto') appStatus.settings.default_era = era;
    appStatus.settings.default_mode = mode;
    await fetch('/_api/settings', {
      method: 'POST',
      headers: apiHeaders(),
      body: JSON.stringify(Object.fromEntries(Object.entries(appStatus.settings).filter(([key]) => key !== 'modem_custom_dials')))
    }).catch(() => {});
  }
  showToast('Active: ' + (modem || 'Proxy default') + ' | Era ' + era + ' | ' + mode);
}

/* ── Built-in RSS News Feeds Tab ── */
async function loadFeedsTab() {
  const res = await fetch('/_api/feeds');
  const d = await res.json();
  feedData = d;
  document.getElementById('feedRefreshMins').value = d.rss_refresh_minutes || 15;
  document.getElementById('feedSourceCount').textContent = (d.feeds || []).length;
  document.getElementById('feedArticleCount').textContent = (d.articles || []).length;

  const stMap = {};
  (d.statuses || []).forEach(s => { stMap[s.url] = s; });

  const tbody = document.getElementById('feedsTableBody');
  tbody.innerHTML = (d.feeds || []).map((f, idx) => {
    const st = stMap[f.url];
    const stBadge = st
      ? `<span class="badge ${st.ok ? 'ok' : 'err'}">${esc(st.message)}</span>`
      : `<span class="badge">Pending</span>`;
    return `<tr>
      <td><input type="checkbox" ${f.enabled ? 'checked' : ''} onchange="toggleRssFeed(${idx}, this.checked)"></td>
      <td><b>${esc(f.name)}</b></td>
      <td>${esc(f.category)}</td>
      <td style="max-width:210px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;" title="${esc(f.url)}"><code>${esc(f.url)}</code></td>
      <td>${stBadge}</td>
      <td><button class="win-btn" onclick="deleteRssFeed(${idx})">✖</button></td>
    </tr>`;
  }).join('');

  const abody = document.getElementById('articlesPreviewBody');
  abody.innerHTML = (d.articles || []).slice(0, 60).map(a =>
    `<tr>
      <td><span class="badge">${esc(a.source_name)}</span></td>
      <td>${esc(a.category)}</td>
      <td><a href="#" onclick="event.preventDefault();navigateTo('http://www.msn.com/article?id=${escAttr(a.id)}')"><b>${esc(a.title)}</b></a></td>
      <td><button class="win-btn" onclick="navigateTo('http://www.msn.com/article?id=${escAttr(a.id)}')">Read</button></td>
    </tr>`
  ).join('') || '<tr><td colspan="4">Click <b>Crawl &amp; Refresh All Feeds Now</b> to fetch live stories.</td></tr>';
}

async function saveFeedsPayload(feedsList) {
  const mins = parseInt(document.getElementById('feedRefreshMins').value || '15', 10);
  const res = await fetch('/_api/feeds', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ rss_refresh_minutes: mins, rss_feeds: feedsList })
  });
  const data = await res.json();
  if (data.ok) {
    showToast(`Saved feeds & refreshed (${data.article_count} articles)`);
    paintDirty(false);
    await loadFeedsTab();
  } else {
    showToast('Error: ' + (data.error || 'failed'));
  }
}

async function addRssFeed() {
  if (!feedData) await loadFeedsTab();
  const name = document.getElementById('newFeedName').value.trim();
  const url = document.getElementById('newFeedUrl').value.trim();
  const category = document.getElementById('newFeedCat').value.trim() || 'Technology';
  if (!name || !url) return showToast('Enter both Feed Name and URL');
  const next = [...(feedData.feeds || []), { name, url, category, enabled: true }];
  document.getElementById('newFeedName').value = '';
  document.getElementById('newFeedUrl').value = '';
  await saveFeedsPayload(next);
}

async function toggleRssFeed(idx, enabled) {
  if (!feedData) return;
  feedData.feeds[idx].enabled = enabled;
  await saveFeedsPayload(feedData.feeds);
}

async function deleteRssFeed(idx) {
  if (!feedData) return;
  feedData.feeds.splice(idx, 1);
  await saveFeedsPayload(feedData.feeds);
}

async function forceRefreshFeeds() {
  showToast('Crawling RSS / Atom / JSON feeds...');
  const res = await fetch('/_api/feeds/refresh', {
    method: 'POST',
    headers: apiHeaders(),
    body: '{}'
  });
  const data = await res.json();
  if (data.ok) {
    showToast(`Refreshed ${data.article_count} live news stories!`);
    await loadFeedsTab();
  }
}

/* ── Site Manager & File Editor ── */
async function loadSitesList() {
  const res = await fetch('/_api/sites');
  const data = await res.json();
  const box = document.getElementById('siteListBox');
  box.innerHTML = '';
  (data.sites || []).forEach(s => {
    const div = document.createElement('div');
    div.className = 'list-item' + (s.domain === selectedDomain ? ' selected' : '');
    div.innerHTML = `<span>📁 <b>${esc(s.domain)}</b></span><span class="badge">${s.file_count}</span>`;
    div.onclick = () => selectSite(s.domain);
    box.appendChild(div);
  });
  if (!selectedDomain && data.sites && data.sites.length > 0) {
    selectSite(data.sites[0].domain);
  }
}

async function selectSite(domain) {
  selectedDomain = domain;
  selectedFile = null;
  document.getElementById('filesHeaderLabel').textContent = domain;
  await loadSitesList();
  const res = await fetch('/_api/sites/files?domain=' + encodeURIComponent(domain));
  const data = await res.json();
  const fbox = document.getElementById('fileListBox');
  fbox.innerHTML = '';
  (data.files || []).forEach(f => {
    const div = document.createElement('div');
    div.className = 'list-item' + (f.path === selectedFile ? ' selected' : '');
    const icon = f.editable ? '📄' : '🖼️';
    div.innerHTML = `<span style="overflow:hidden;text-overflow:ellipsis;">${icon} ${esc(f.path)}</span><span style="font-size:10px;opacity:0.75;">${f.size}B</span>`;
    div.onclick = () => selectSiteFile(domain, f);
    fbox.appendChild(div);
  });
  if (data.files && data.files.length > 0) {
    const idx = data.files.find(x => x.path === 'index.html') || data.files[0];
    if (idx) selectSiteFile(domain, idx);
  } else {
    document.getElementById('codeEditor').value = '';
    document.getElementById('editingPathLabel').textContent = domain + ' (empty — click + File)';
  }
}

async function selectSiteFile(domain, fileObj) {
  selectedFile = fileObj.path;
  document.querySelectorAll('#fileListBox .list-item').forEach(el => {
    el.classList.toggle('selected', el.textContent.includes(fileObj.path));
  });
  document.getElementById('editingPathLabel').textContent = `data/sites/${domain}/${fileObj.path}`;
  if (!fileObj.editable) {
    document.getElementById('codeEditor').value = `/* Binary file (${fileObj.size} bytes). Preview at http://${domain}/${fileObj.path} */`;
    return;
  }
  const res = await fetch(`/_api/sites/file?domain=${encodeURIComponent(domain)}&path=${encodeURIComponent(fileObj.path)}`);
  const data = await res.json();
  document.getElementById('codeEditor').value = data.content || '';
}

async function saveCurrentFile() {
  if (!selectedDomain || !selectedFile) return showToast('Select a site and file first');
  const content = document.getElementById('codeEditor').value;
  const res = await fetch('/_api/sites/file', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ domain: selectedDomain, path: selectedFile, content })
  });
  const data = await res.json();
  if (data.ok) {
    showToast('Saved ' + selectedDomain + '/' + selectedFile);
    selectSite(selectedDomain);
  } else {
    showToast('Error: ' + (data.error || 'save failed'));
  }
}

document.addEventListener('keydown', e => {
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
    if (document.getElementById('tab-editor').classList.contains('active')) {
      e.preventDefault();
      saveCurrentFile();
    }
  }
});

async function promptNewSite() {
  const domain = prompt('Enter domain name for new local 90s site (e.g. www.myretro96.org):', 'www.myretro96.org');
  if (!domain) return;
  const starter = `<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">\n<html>\n<head><title>Welcome to ${domain}</title></head>\n<body bgcolor="#C0C0C0" text="#000000" link="#0000EE" vlink="#551A8B">\n<center>\n<table width="580" border="2" cellpadding="10" cellspacing="0" bgcolor="#FFFFFF">\n<tr bgcolor="#000080"><td><font face="Arial" size="4" color="#FFFFFF"><b>Welcome to ${domain}</b></font></td></tr>\n<tr><td>\n<p>Hosted locally on <b>RetroWeb</b>!</p>\n<p><img src="http://www.retroweb.org/cgi-bin/counter.gif?site=${domain}" alt="Counter"></p>\n<p><a href="http://www.msn.com/">MSN.com</a> &middot; <a href="http://www.yahoo.com/">Yahoo!</a> &middot; <a href="http://www.google.com/">Google</a></p>\n</td></tr></table>\n</center>\n</body>\n</html>\n`;
  await fetch('/_api/sites/file', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ domain, path: 'index.html', content: starter })
  });
  selectedDomain = domain.trim().toLowerCase();
  await selectSite(selectedDomain);
  showToast('Created site ' + selectedDomain);
}

async function promptNewFile() {
  if (!selectedDomain) return showToast('Create or select a domain first');
  const p = prompt('Enter relative file path (e.g. about.html or links/index.html):', 'about.html');
  if (!p) return;
  await fetch('/_api/sites/file', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ domain: selectedDomain, path: p, content: '<html><body><h1>New Page</h1></body></html>\n' })
  });
  await selectSite(selectedDomain);
}

async function uploadBinaryAsset(input) {
  if (!selectedDomain || !input.files || !input.files[0]) return;
  const file = input.files[0];
  const relPath = prompt('Save uploaded file under path:', 'images/' + file.name);
  if (!relPath) return;
  const buf = await file.arrayBuffer();
  let binary = '';
  const bytes = new Uint8Array(buf);
  for (let i = 0; i < bytes.byteLength; i++) binary += String.fromCharCode(bytes[i]);
  const b64 = btoa(binary);
  const res = await fetch('/_api/sites/file', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ domain: selectedDomain, path: relPath, base64: b64 })
  });
  const data = await res.json();
  input.value = '';
  if (data.ok) {
    showToast('Uploaded ' + relPath);
    selectSite(selectedDomain);
  }
}

async function deleteSelectedFile() {
  if (!selectedDomain || !selectedFile) return;
  if (!confirm(`Delete ${selectedDomain}/${selectedFile}?`)) return;
  await fetch('/_api/sites/delete-file', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ domain: selectedDomain, path: selectedFile })
  });
  selectSite(selectedDomain);
}

async function deleteSelectedSite() {
  if (!selectedDomain) return;
  if (!confirm(`Delete ALL local files for ${selectedDomain}?`)) return;
  await fetch('/_api/sites/delete-file', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ domain: selectedDomain, path: '*' })
  });
  selectedDomain = null;
  loadSitesList();
}

function openSelectedSiteInBrowser() {
  if (!selectedDomain) return;
  navigateTo('http://' + selectedDomain + '/');
}

function insertSnippet(kind) {
  const ta = document.getElementById('codeEditor');
  const map = {
    table: '\n<table width="100%" border="1" cellpadding="6" cellspacing="0" bgcolor="#FFFFE0">\n  <tr><td><b>Cell 1</b></td><td>Cell 2</td></tr>\n</table>\n',
    marquee: '\n<marquee bgcolor="#000080" scrolldelay="90"><font color="#FFFF00"><b>*** BREAKING 1998 UPDATE ***</b></font></marquee>\n',
    counter: `\n<img src="http://www.retroweb.org/cgi-bin/counter.gif?site=${selectedDomain || 'mysite'}" width="86" height="22" alt="Counter">\n`,
    badge: '\n<a href="http://www.retroweb.org/status.html"><img src="http://www.retroweb.org/badges/retroweb.gif" width="88" height="31" border="0"></a>\n'
  };
  const snip = map[kind] || '';
  const s = ta.selectionStart || 0;
  ta.value = ta.value.slice(0, s) + snip + ta.value.slice(ta.selectionEnd || s);
}

/* ── Wayback Importer & Forking ── */
async function scanWaybackCdx() {
  const domain = document.getElementById('wbDomainInput').value.trim();
  const era = document.getElementById('wbEraInput').value.trim();
  const limit = parseInt(document.getElementById('wbMaxPages').value || '20', 10);
  document.getElementById('wbStatusMsg').textContent = 'Querying Internet Archive CDX index...';
  const res = await fetch('/_api/wayback/scan', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ domain, era, limit })
  });
  const data = await res.json();
  const tbody = document.getElementById('cdxTableBody');
  tbody.innerHTML = '';
  if (!data.ok) {
    document.getElementById('wbStatusMsg').textContent = 'CDX Error: ' + (data.error || 'failed');
    return;
  }
  document.getElementById('wbStatusMsg').textContent = `Found ${data.records.length} archived URLs around ${era}.`;
  (data.records || []).forEach(r => {
    const tr = document.createElement('tr');
    tr.innerHTML = `<td><code>${esc(r.timestamp)}</code></td><td style="word-break:break-all;">${esc(r.original)}</td><td>${esc(r.mimetype)}</td><td><button class="win-btn" onclick="navigateTo('${escAttr(r.original)}')">View</button></td>`;
    tbody.appendChild(tr);
  });
}

async function importWaybackSite() {
  const domain = document.getElementById('wbDomainInput').value.trim();
  const era = document.getElementById('wbEraInput').value.trim();
  const max_pages = parseInt(document.getElementById('wbMaxPages').value || '10', 10);
  document.getElementById('wbStatusMsg').textContent = `Downloading up to ${max_pages} raw snapshots from archive.org into data/sites/${domain}/ ...`;
  const res = await fetch('/_api/wayback/import', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ domain, era, max_pages })
  });
  const data = await res.json();
  if (data.ok) {
    document.getElementById('wbStatusMsg').textContent = `Imported ${data.saved.length} files into data/sites/${data.domain}/!`;
    showToast(`Imported ${data.saved.length} files for ${data.domain}`);
    selectedDomain = data.domain;
    refreshStatus();
  } else {
    document.getElementById('wbStatusMsg').textContent = 'Import failed: ' + (data.error || 'unknown');
  }
}

async function forkDomainByName(domain) {
  const res = await fetch('/_api/wayback/fork', {
    method: 'POST',
    headers: apiHeaders(),
    body: JSON.stringify({ domain })
  });
  const data = await res.json();
  if (data.ok) {
    selectedDomain = data.domain;
    showToast(`Forked ${data.files.length} files to data/sites/${data.domain}`);
    switchTab('editor');
    selectSite(data.domain);
  }
}

async function forkCurrentDomain() {
  const raw = document.getElementById('urlInput').value.trim();
  try {
    const h = new URL(normalizeUserUrl(raw)).hostname;
    const res = await fetch('/_api/wayback/fork', {
      method: 'POST',
      headers: apiHeaders(),
      body: JSON.stringify({ domain: h })
    });
    const data = await res.json();
    if (!data.ok) {
      return showToast(data.error || 'Built-in emulated startpage — surf any Wayback site to fork!');
    }
    selectedDomain = h;
    switchTab('editor');
    selectSite(h);
    if (data.files && data.files.length > 0) {
      showToast(`Forked ${data.files.length} cached files for ${h} into editor!`);
    }
  } catch (_) {}
}

async function clearDiskCache() {
  if (!confirm('Clear all cached Wayback Machine snapshots from disk? (Curated data/sites/ will NOT be touched.)')) return;
  await fetch('/_api/cache/clear', { method: 'POST', headers: apiHeaders(), body: '{}' });
  showToast('Cleared Wayback cache');
  refreshStatus();
}

/* ── Control Panel & Telemetry ── */
let statusDetailTimer = null;
let statusDetailAttempts = 0;
function renderStatusDetails(st) {
  const ready = st.status_details_ready || {};
  if (ready.mail_accounts !== false && st.mail_accounts) {
    const cnt = st.mail_accounts.length;
    const names = st.mail_accounts.slice(0, 5).map(a => a.email).join(', ');
    document.getElementById('mailAccountsLabel').innerHTML = cnt > 0
      ? `<b>Registered Mailboxes (${cnt}):</b> <code>${esc(names)}</code>`
      : `<b>Registered Mailboxes (0):</b> Sign up free on Hotmail, AOL NetMail, Prodigy, or MindSpring!`;
  } else if (ready.mail_accounts === false) {
    document.getElementById('mailAccountsLabel').textContent = 'Loading mailbox summary...';
  }
  if (ready.serial_ports !== false) {
    const portList = document.getElementById('modemPortList');
    portList.replaceChildren(...(st.serial_ports || []).map(p => { const o = document.createElement('option'); o.value = p; return o; }));
  }
  const cbody = document.getElementById('cachedDomainsBody');
  if (ready.cache === false) {
    cbody.innerHTML = '<tr><td colspan="4">Loading Wayback cache summary...</td></tr>';
  } else {
    cbody.innerHTML = (st.cache?.domains || []).map(d =>
      `<tr><td><b>${esc(d.domain)}</b></td><td>${esc(d.era)}</td><td>${d.snapshots}</td><td><button class="win-btn" onclick="forkDomainByName('${escAttr(d.domain)}')">Fork -&gt; Local</button></td></tr>`
    ).join('') || '<tr><td colspan="4">No Wayback pages cached yet — surf any 90s domain to populate!</td></tr>';
  }
  if (ready.docker_sites !== false) {
    const dockerSelect = document.getElementById('ruleDockerSite');
    const selectedDockerSite = dockerSelect.value;
    dockerSelect.innerHTML = '<option value="">Auto: folder named for domain</option>' +
      (st.docker_sites || []).map(site => `<option value="${escAttr(site.id)}">${esc(site.id)}${site.running ? ' (running :' + site.host_port + ')' : ''}</option>`).join('');
    dockerSelect.value = selectedDockerSite;
  }
  if (st.status_details_pending && statusDetailTimer === null && statusDetailAttempts < 120) {
    statusDetailTimer = setTimeout(async () => {
      statusDetailTimer = null;
      statusDetailAttempts++;
      try {
        const response = await fetch('/_api/status');
        if (response.ok) renderStatusDetails(await response.json());
      } catch (_) {}
    }, 500);
  }
}
async function refreshStatus() {
  if (OFF_LAN) {
    /* There is nothing to load: proxy.rs does not serve /_api/* to a socket
       outside the private ranges. The static shell labels stay as authored. */
    document.documentElement.classList.add('settings-hidden');
    return;
  }
  if (statusDetailTimer !== null) clearTimeout(statusDetailTimer);
  statusDetailTimer = null;
  statusDetailAttempts = 0;
  const res = await fetch('/_api/status?refresh=1', { headers: apiHeaders() });
  const st = await res.json();
  appStatus = st;
  const warn = document.getElementById('noPassWarning');
  if (warn) warn.style.display = st.auth_required ? 'none' : 'block';
  const adminLabel = document.getElementById('adminStateLabel');
  if (adminLabel) adminLabel.textContent = st.auth_required ? 'Admin password: set' : 'Admin password: not set';
  if (st.auth_required && !st.auth_ok) {
    document.documentElement.classList.add('settings-hidden');
    showSettingsButton(true);
  } else {
    document.documentElement.classList.remove('settings-hidden');
    showSettingsButton(false);
  }

  if (!initialFrameSynced && st.settings.default_startpage) {
    initialFrameSynced = true;
    if (st.settings.default_startpage !== 'http://www.msn.com/') {
      document.getElementById('urlInput').value = st.settings.default_startpage;
      frame.src = '/_proxy/' + st.settings.default_startpage;
    }
  }

  document.getElementById('hostOsBadge').textContent = st.host_os;
  const port = (st.listen_addr || ':8080').split(':').pop() || '8080';
  const hostName = window.location.hostname || '127.0.0.1';
  document.getElementById('proxyPortLabel').textContent = `HTTP/FTP Proxy Port: ${port}`;
  document.getElementById('setupHostHttp').textContent = hostName;
  document.getElementById('setupHostFtp').textContent = hostName;
  document.getElementById('setupPortHttp').textContent = port;
  document.getElementById('setupPortFtp').textContent = port;
  document.getElementById('setupCurlCmd').textContent = `curl -x http://${hostName}:${port} http://www.mindspring.com/`;

  if (st.browservice_runtime) {
    document.getElementById('bvRuntimeLabel').textContent = st.browservice_runtime;
  }
  if (st.mail_ports) {
    const sm = (st.mail_ports.smtp || [2525]).join('/');
    const po = (st.mail_ports.pop3 || [1110]).join('/');
    const im = (st.mail_ports.imap || [1143]).join('/');
    document.getElementById('mailPortsLabel').textContent = `SMTP :${sm} | POP3 :${po} | IMAP4 :${im}`;
  }

  document.getElementById('modemSelect').value = getCookie('rw_modem') || '';
  document.getElementById('cfgModemProfile').value = st.settings.modem_profile;
  document.getElementById('eraSelect').value = getCookie('rw_era') || (st.settings.auto_era !== false ? 'auto' : st.settings.default_era.slice(0, 4));
  if (!getCookie('rw_mode')) document.getElementById('modeSelect').value = st.settings.default_mode;

  const enabledSet = new Set((st.settings.emulated_startpages || []).map(x => x.toLowerCase()));
  document.querySelectorAll('.sp-chk').forEach(chk => {
    chk.checked = enabledSet.has(chk.value);
  });
  document.getElementById('cfgDefaultStartpage').value = st.settings.default_startpage || 'http://www.msn.com/';
  document.getElementById('cfgPipelineOrder').value = (st.settings.pipeline_order || ['local_cache','real_protoweb','archive_org','browservice','raw_live']).join(', ');
  document.getElementById('cfgProtowebProxy').value = st.settings.protoweb_proxy || 'wayback.protoweb.org:7851';
  document.getElementById('cfgProtoSearch').checked = st.settings.protoweb_search_enabled !== false;
  document.getElementById('cfgBrowservice').checked = st.settings.browservice_enabled !== false;
  document.getElementById('cfgHttpsMitm').checked = !!st.settings.https_interception_enabled;
  document.getElementById('cfgHttpsSslv3').checked = !!st.settings.https_sslv3_enabled;
  document.getElementById('cfgHttpsExport40').checked = !!st.settings.https_export40_enabled;
  document.getElementById('cfgWeatherCity').value = st.settings.weather_city || '';
  var rwf = document.getElementById('cfgWeatherFromIp'); if (rwf) rwf.checked = st.settings.weather_from_ip !== false;
  var rtf = document.getElementById('cfgTrustForwarded'); if (rtf) rtf.checked = st.settings.trust_forwarded_headers !== false;
  document.getElementById('cfgModemEnabled').checked = st.settings.virtual_modem_enabled || false;
  document.getElementById('cfgModemSound').checked = st.settings.modem_dial_sound_enabled !== false;
  document.getElementById('cfgRetroServicesOnly').checked = !!st.settings.retro_services_only;
  document.getElementById('cfgPppExternalMail').checked = !!st.settings.ppp_external_mail_enabled;
  document.getElementById('cfgPppExternalMessenger').checked = !!st.settings.ppp_external_messenger_enabled;
  document.getElementById('cfgModemPort').value = st.settings.modem_serial_port || '';
  document.getElementById('cfgModemBaud').value = st.settings.modem_baud_rate || 115200;
  document.getElementById('cfgModemLinkProfile').value = st.settings.modem_link_profile ?? 'v90_56k';
  document.getElementById('cfgSerialFallback').value = st.settings.dial_plan?.serial_fallback ?? '1';
  document.getElementById('cfgSipFallback').value = st.settings.dial_plan?.sip_fallback ?? '';
  renderPhoneRoutes(st.settings.modem_custom_dials || []);
  loadSipControls(st);

  const grid = document.getElementById('telemetryGrid');
  const cards = [
    ['Total Requests', st.stats.total_requests],
    ['Startpages', st.stats.startpage_hits],
    ['Webmail Hits', st.stats.webmail_hits || 0],
    ['ProtoWeb Upstream', st.stats.protoweb_hits || 0],
    ['Archive.org', (st.stats.wayback_cache_hits || 0) + (st.stats.wayback_fetches || 0)],
    ['Browservice :88', st.stats.browservice_hits || 0],
    ['Raw live passthroughs', st.stats.live_passthroughs],
    ['Docker Site Requests', st.stats.docker_site_hits || 0],
    ['RSS Stories', st.rss_article_count],
    ['Indexed pages', (st.stats.cache_search || {}).running ? ((st.stats.cache_search || {}).indexed || 0) : '—'],
    ['Search index', (st.stats.cache_search || {}).running ? ((st.stats.cache_search || {}).scanning ? 'Checking: ' + ((st.stats.cache_search || {}).scanned || 0) : 'Ready') : 'Unavailable'],
    ['Search index disk', Math.round(((st.stats.cache_search || {}).index_bytes || 0) / 1048576 * 10) / 10 + ' MB']
  ];
  grid.innerHTML = cards.map(([k, v]) => `<div class="stat-card bevel-in"><div class="k">${k}</div><div class="v">${v}</div></div>`).join('');

  renderStatusDetails(st);

  const rbody = document.getElementById('rulesTableBody');
  rbody.innerHTML = (st.settings.domain_rules || []).map((r, idx) =>
    `<tr>
      <td><a href="#" onclick="event.preventDefault();navigateTo('http://${escAttr(r.domain)}/')"><b>${esc(r.domain)}</b></a></td>
      <td><span class="badge">${esc(r.mode)}</span></td>
      <td><code>${esc(r.target_domain || '—')}</code></td>
      <td><code>${esc(r.upstream_ip || '—')}</code></td>
      <td><code>${esc(r.docker_site || 'Auto')}</code></td>
      <td><code>${esc(r.era)}</code></td>
      <td>${esc(r.category)}</td>
      <td>${esc(r.title)}</td>
      <td><button class="win-btn" onclick="editDomainRule(${idx})">Edit</button> <button class="win-btn" onclick="removeDomainRule(${idx})">✖</button></td>
    </tr>`
  ).join('');

  const lbody = document.getElementById('logsTableBody');
  lbody.innerHTML = (st.recent_logs || []).slice(0, 40).map(l =>
    `<tr>
      <td>${l.id}</td>
      <td><code>${esc(l.via)}</code></td>
      <td>${esc(l.method)}</td>
      <td style="max-width:290px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(l.url)}</td>
      <td><span class="badge">${esc(l.source)}</span></td>
      <td>${l.status}</td>
      <td>${l.bytes} B</td>
      <td>${esc(l.modem)}</td>
    </tr>`
  ).join('');
}

let botLoadRequest = 0;
let botSampling = {};
function openBotAdvanced() {
  document.querySelectorAll('[data-bot-sampler]').forEach(e => { const v = botSampling[e.dataset.botSampler]; e.value = Array.isArray(v) ? v.join('\n') : (v ?? ''); });
  document.getElementById('botAdvanced').style.display = 'flex';
  document.querySelector('[data-bot-sampler]').focus();
}
function closeBotAdvanced(save) {
  if (save) {
    const next = {};
    for (const e of document.querySelectorAll('[data-bot-sampler]')) {
      if (!e.checkValidity()) { e.reportValidity(); return; }
      if (!e.value.trim()) continue;
      if (e.tagName === 'TEXTAREA') { const lines = e.value.split(/\r?\n/).filter(v=>v.trim()); if (lines.length) next[e.dataset.botSampler] = lines; }
      else { const v = Number(e.value); if (!Number.isFinite(v)) return showToast('Invalid sampler value'); next[e.dataset.botSampler] = v; }
    }
    if ('max_tokens' in next && 'max_completion_tokens' in next) return showToast('Choose only one maximum token field');
    botSampling = next;
  }
  document.getElementById('botAdvanced').style.display = 'none';
}
function resetBotExtras(bot) {
  botSampling = bot?.sampling || {};
  const key = document.getElementById('botApiKey'); key.value = ''; key.placeholder = bot?.has_api_key ? 'Saved (leave blank to keep)' : 'No key configured';
  document.getElementById('botClearKey').checked = false;
  closeBotAdvanced(false);
}
document.addEventListener('keydown', e => { if (e.key === 'Escape' && document.getElementById('botAdvanced').style.display === 'flex') closeBotAdvanced(false); });

async function loadBots() {
  const container = document.getElementById('botList');
  const requestId = ++botLoadRequest;
  const headers = apiHeaders();
  try {
    const response = await fetch('/_api/bots', { headers });
    if (requestId !== botLoadRequest) return;
    if (response.status === 401 || response.status === 403) {
      const tokenEntered = !!headers['X-Admin-Token'];
      container.textContent = tokenEntered
        ? 'Could not show chatbots: the admin password/token is incorrect. Check it above, then click Show chatbots or Refresh.'
        : 'Chatbots are hidden until authorized. Enter the configured admin password/token above, then click Show chatbots or Refresh.';
      return;
    }
    const data = await response.json();
    if (requestId !== botLoadRequest) return;
    container.replaceChildren();
    if (!response.ok || !data.ok) { container.textContent = data.error || 'Could not load chatbots. Please try Refresh.'; return; }
    if (!Array.isArray(data.bots)) { container.textContent = 'Could not load chatbots: invalid server response.'; return; }
    if (!data.bots.length) { container.textContent = 'No chatbots configured.'; return; }
    for (const bot of data.bots) {
      const row = document.createElement('div');
      row.style = 'display:flex;gap:8px;align-items:center;flex-wrap:wrap;margin:4px 0';
      const label = document.createElement('span');
      label.textContent = bot.email + ' — ' + bot.url + (bot.model ? ' — ' + bot.model : '') + (bot.character_name ? ' — Character: ' + bot.character_name + (bot.has_avatar ? ' (avatar saved)' : ' (re-upload card to add avatar)') : ' — No character card');
      const edit = document.createElement('button'); edit.className = 'win-btn'; edit.textContent = 'Edit';
      edit.onclick = () => { document.getElementById('botEmail').value = bot.email; document.getElementById('botUrl').value = bot.url; document.getElementById('botModel').value = bot.model || ''; resetBotExtras(bot); };
      const remove = document.createElement('button'); remove.className = 'win-btn'; remove.textContent = 'Remove';
      remove.onclick = async () => { if (!confirm('Remove ' + bot.email + '?')) return; const result = await (await fetch('/_api/bots/remove', {method:'POST', headers:apiHeaders(), body:JSON.stringify({email:bot.email})})).json(); if (!result.ok) showToast(result.error || 'Could not remove bot'); await loadBots(); };
      const card = document.createElement('input'); card.type = 'file'; card.accept = '.png,image/png'; card.title = 'Choose a character card PNG';
      const upload = document.createElement('button'); upload.className = 'win-btn'; upload.textContent = 'Upload / replace card';
      upload.onclick = async () => { if (!card.files.length) return showToast('Choose a PNG character card first'); try { await uploadBotCard(bot.email, card.files[0]); showToast('Character card saved'); await loadBots(); } catch (error) { showToast(error.message); } };
      row.append(label, edit, card, upload);
      if (bot.character_name) { const clear = document.createElement('button'); clear.className = 'win-btn'; clear.textContent = 'Remove card'; clear.onclick = async () => { if (!confirm('Remove the card from ' + bot.email + '?')) return; try { const result = await (await fetch('/_api/bots/card/remove', {method:'POST',headers:apiHeaders(),body:JSON.stringify({email:bot.email})})).json(); if (!result.ok) throw new Error(result.error || 'Could not remove card'); showToast('Card removed'); await loadBots(); } catch (error) { showToast(error.message); } }; row.append(clear); }
      row.append(remove); container.append(row);
    }
  } catch (_) { if (requestId === botLoadRequest) container.textContent = 'Could not load chatbots. Check the connection and click Refresh.'; }
}
async function uploadBotCard(email, file) {
  if (file.size > 15 * 1024 * 1024) throw new Error('Card PNG is larger than 15 MiB');
  const headers = apiHeaders(); headers['Content-Type'] = 'application/octet-stream';
  const result = await (await fetch('/_api/bots/card?email=' + encodeURIComponent(email), {method:'POST', headers, body:await file.arrayBuffer()})).json();
  if (!result.ok) throw new Error(result.error || 'Could not import card');
  document.getElementById('botNotice').textContent = (result.warnings || []).join('\n');
}
async function saveBot() {
  const payload = { email: document.getElementById('botEmail').value.trim(), url: document.getElementById('botUrl').value.trim(), model: document.getElementById('botModel').value.trim(), api_key: document.getElementById('botApiKey').value.trim(), clear_api_key: document.getElementById('botClearKey').checked, sampling: botSampling };
  try {
    const result = await (await fetch('/_api/bots', {method:'POST', headers:apiHeaders(), body:JSON.stringify(payload)})).json();
    if (!result.ok) return showToast(result.error || 'Could not save bot');
    resetBotExtras();
    const card = document.getElementById('botCard');
    if (card.files.length) { try { await uploadBotCard(payload.email, card.files[0]); } catch (error) { await loadBots(); return showToast('Bot saved, but card failed: ' + error.message); } }
    showToast('Bot saved'); document.getElementById('botEmail').value = ''; card.value = ''; await loadBots();
  } catch (_) { showToast('Could not save bot'); }
}

function updatePhoneType() {
  const type = document.getElementById('phoneType').value;
  const label = document.getElementById('phoneTargetLabel');
  document.getElementById('phoneSipWrap').style.display = type === 'sip' ? '' : 'none';
  label.firstChild.textContent = type === 'telnet' ? 'Telnet host and port' : type === 'sip' ? 'Phone number or SIP address' : type === 'serial' ? 'Serial port' : 'Host executable / command';
  document.getElementById('phoneTarget').placeholder = type === 'telnet' ? 'bbs.example.org:23' : type === 'sip' ? '0015551234567 or bob@sip.example.org' : type === 'serial' ? 'COM3 or /dev/ttyUSB0' : '"C:\\BBS\\server.exe" --option';
  document.getElementById('phoneHelp').textContent = type === 'telnet' ? 'Use a host name or IP address and optional port (default 23). Telnet negotiation is handled by RetroWeb.' : type === 'sip' ? 'A phone number is dialled through the provider configured for this number (or your SIP line when none is set); a user@host address or sip: URI is called directly. The modem DSP bridges the call, so any dial-up service answers: another RetroWeb, a BBS or an ISP.' : type === 'serial' ? 'Assign a local serial port to this internal number. SIP callers can ring the connected PC; configure the PC to answer with ATA or ATS0. Uses the Serial baud setting.' : type === 'console' ? 'Run an interactive host console program, such as cmd.exe on Windows or lynx on Linux. Windows 10 1809 or later is required. Use an ANSI terminal with CP437 encoding. Quote executable paths containing spaces.' : 'For stream-based programs using stdin and stdout. Quote paths containing spaces. Existing program routes keep using this mode.';
}
function clearPhoneForm() {
  editingPhone = null;
  document.getElementById('phoneFormTitle').textContent = 'Add a phone number';
  for (const id of ['phoneNumber','phoneLabel','phoneTarget','phoneTrunkServer','phoneTrunkUser','phoneTrunkPass','phoneTrunkRealm','phoneMultilink']) document.getElementById(id).value = '';
  document.getElementById('phoneType').value = 'telnet';
  document.getElementById('phoneModemMode').value = 'auto';
  updatePhoneType();
}
const PHONE_MODES = {auto:'Automatic', v90_56k:'up to 56000 (V.90)', v92_56k:'up to 56000 (V.92)', v34_33600:'up to 33600', v34_28800:'up to 28800', v34_19200:'up to 19200', v32_14400:'up to 14400', v22_9600:'up to 9600', v22_4800:'up to 4800', v22_2400:'up to 2400', v22_1200:'up to 1200', v21_300:'300 (V.21)', retroweb:'RetroWeb Native'};
function phoneModeTag(mode) {
  if (!mode || mode === 'auto' || !PHONE_MODES[mode]) return '';
  return ' <span style="color:#666;">&middot; ' + PHONE_MODES[mode] + '</span>';
}
function renderPhoneRoutes(routes) {
  const body = document.getElementById('phoneRoutesBody');
  body.innerHTML = routes.length ? routes.map((r,i) => `<tr><td>${esc(r.dial_number)}</td><td>${esc(r.label || '')}</td><td>${r.route_type === 'telnet' ? 'Telnet' : r.route_type === 'sip' ? 'SIP call' + phoneModeTag(r.modem_mode) : r.route_type === 'console' ? 'Interactive console' : r.route_type === 'serial' ? 'Serial modem' : 'Host program (pipes)'}</td><td style="word-break:break-all">${esc(r.command)}${r.route_type === 'sip' && r.sip_trunk && r.sip_trunk.server ? ' <span style="color:#666;">via ' + esc(r.sip_trunk.server) + '</span>' : ''}</td><td><button class="win-btn" onclick="editPhone(${i})">Edit</button> <button class="win-btn" onclick="deletePhone(${i})">Delete</button></td></tr>`).join('') : '<tr><td colspan="5">No custom numbers yet.</td></tr>';
}
function editPhone(i) {
  const route = (appStatus?.settings?.modem_custom_dials || [])[i]; if (!route) return;
  editingPhone = i;
  document.getElementById('phoneFormTitle').textContent = 'Edit phone number';
  document.getElementById('phoneNumber').value = route.dial_number;
  document.getElementById('phoneLabel').value = route.label || '';
  document.getElementById('phoneType').value = route.route_type === 'telnet' ? 'telnet' : route.route_type === 'console' ? 'console' : route.route_type === 'sip' ? 'sip' : route.route_type === 'serial' ? 'serial' : 'program';
  document.getElementById('phoneTarget').value = route.command;
  const t = route.sip_trunk || {};
  document.getElementById('phoneTrunkServer').value = t.server || '';
  document.getElementById('phoneTrunkUser').value = t.username || '';
  document.getElementById('phoneTrunkPass').value = t.password || '';
  document.getElementById('phoneTrunkRealm').value = t.realm || '';
  document.getElementById('phoneMultilink').value = t.multilink_count ?? '';
  const mode = document.getElementById('phoneModemMode');
  mode.value = PHONE_MODES[route.modem_mode] ? route.modem_mode : 'auto';
  updatePhoneType();
}
async function postPhones(routes) {
  const res = await fetch('/_api/modem-routes', {method:'POST',headers:apiHeaders(),body:JSON.stringify(routes)});
  const data = await res.json(); if (!res.ok || !data.ok) throw new Error(data.error || 'Unable to save phone numbers');
  await refreshStatus();
}
async function savePhoneRoute() {
  const number=document.getElementById('phoneNumber').value.trim();
  const name=document.getElementById('phoneLabel').value.trim();
  const type=document.getElementById('phoneType').value;
  const target=document.getElementById('phoneTarget').value.trim();
  const sip_trunk={server:document.getElementById('phoneTrunkServer').value.trim(),username:document.getElementById('phoneTrunkUser').value.trim(),password:document.getElementById('phoneTrunkPass').value,realm:document.getElementById('phoneTrunkRealm').value.trim()};
  const links=document.getElementById('phoneMultilink').value;
  if (type==='sip' && links!=='' && (!Number.isInteger(Number(links)) || Number(links)<1 || Number(links)>8)) return showToast('Choose 1–8 MLPPP links or leave empty');
  if (type==='sip' && links!=='') sip_trunk.multilink_count=Number(links);
  if (!/^[0-9]{1,64}$/.test(number)) return showToast('Enter a phone number using digits only');
  if (['1','2','3','4','5','2025550144','12025550144'].includes(number)) return showToast('That number is reserved for a built-in service');
  if (!target) return showToast('Enter a destination');
  if (type === 'sip' && sip_trunk.server && !sip_trunk.username) return showToast('The SIP provider needs an account user name');
  const routes=[...(appStatus?.settings?.modem_custom_dials || [])];
  if (routes.some((r,i) => i !== editingPhone && r.dial_number.trim() === number)) return showToast('That number is already in the directory');
  const modem_mode=type==='sip'?document.getElementById('phoneModemMode').value:'';
  const route={dial_number:number,label:name,route_type:type,command:target,modem_mode:modem_mode,sip_trunk:type==='sip'?sip_trunk:{server:'',username:'',password:'',realm:''}};
  if (editingPhone === null) routes.push(route); else routes[editingPhone]=route;
  try { await postPhones(routes); clearPhoneForm(); showToast('Phone number saved'); } catch(e) { showToast(e.message); }
}
async function deletePhone(i) {
  const routes=[...(appStatus?.settings?.modem_custom_dials || [])]; if (!routes[i] || !confirm('Delete this phone number?')) return;
  routes.splice(i,1);
  try { await postPhones(routes); clearPhoneForm(); showToast('Phone number deleted'); } catch(e) { showToast(e.message); }
}
updatePhoneType();

/* ── SIP Dial-Up Gateway ── */
// Only selecting a different PCM mode changes the existing saved rate caps.
function setDspPcmCeilings() {
  const pcm = Number(document.getElementById('cfgDspPcm').value);
  document.getElementById('cfgDspMaxDown').value = pcm ? 56000 : 33600;
  document.getElementById('cfgDspMaxUp').value = pcm === 48 ? 48000 : 33600;
}

function loadSipControls(st) {
  const s = st.settings || {};
  const srv = s.sip_server || {};
  const dsp = s.modem_dsp || {};
  document.getElementById('cfgSipEnabled').checked = srv.enabled !== false;
  document.getElementById('cfgSipBind').value = srv.bind_address || '0.0.0.0:5060';
  document.getElementById('cfgSipAdvertise').value = srv.advertise_address || '';
  document.getElementById('cfgSipNat').checked = srv.nat_traversal !== false;
  document.getElementById('cfgSipRealm').value = srv.realm || 'retroweb';
  document.getElementById('cfgSipRtpStart').value = srv.rtp_port_start || 10000;
  document.getElementById('cfgSipRtpEnd').value = srv.rtp_port_end || 10100;
  document.getElementById('cfgSipRing').value = srv.ring_timeout_seconds || 30;
  document.getElementById('cfgSipTcp').checked = !!srv.enable_tcp;
  renderSipAccounts(srv.accounts || []);
  renderSipLines(s.sip_lines || [], st.sip);
  document.getElementById('cfgDspEnabled').checked = dsp.enabled !== false;
  document.getElementById('cfgDspAlaw').checked = !!dsp.alaw;
  const mask = Number(dsp.modulations ?? 2063);
  document.getElementById('cfgDspPcm').value = String(mask & 32 ? 48 : mask & 16 ? 16 : 0);
  document.getElementById('cfgDspMaxDown').value = dsp.max_down_bps ?? 33600;
  document.getElementById('cfgDspMaxUp').value = dsp.max_up_bps ?? 33600;
  document.getElementById('cfgDspRxGain').value = dsp.rx_gain_permille ?? 1000;
  document.getElementById('cfgDspPcmRxGain').value = dsp.pcm_rx_gain_permille ?? 1000;
  updateSipStatusLine(st.sip);
}

function renderSipAccounts(accounts) {
  const body = document.getElementById('sipAccountsBody');
  body.innerHTML = accounts.length ? accounts.map((a, i) =>
    `<tr><td>${esc(a.username)}</td><td>${a.password ? '••••' : ''}</td><td><button class="win-btn" onclick="ataProfile(${i}, 'get')">Provision Line 1</button> <button class="win-btn" onclick="showAtaRecommendedSettings(${i})">Recommended settings</button> <button class="win-btn" onclick="ataProfile(${i}, 'rotate')">Rotate URL</button> <button class="win-btn" onclick="ataProfile(${i}, 'revoke')">Revoke URL</button> <button class="win-btn" onclick="deleteSipAccount(${i})">Delete</button></td></tr>`
  ).join('') : '<tr><td colspan="3">No accounts configured: every adapter may connect.</td></tr>';
  document.getElementById('ataGenericProfile').style.display = accounts.length ? 'none' : '';
  closeAtaRecommendedSettings();
}

function ataRecommendedSettings(account, host, bindAddress, alaw) {
  const port = Number(String(bindAddress || '0.0.0.0:5060').split(':').pop());
  const sipPort = Number.isInteger(port) && port > 0 && port <= 65535 ? String(port) : 'Set a fixed SIP listen port first';
  const primary = alaw ? 'G.711a (A-law / PCMA)' : 'G.711u (µ-law / PCMU)';
  const secondary = alaw ? 'G.711u (µ-law / PCMU)' : 'G.711a (A-law / PCMA)';
  return [
    ['SIP Proxy / Registrar / Server', host],
    ['SIP server port', sipPort],
    ['SIP transport', 'UDP'],
    ['Register', 'Yes'],
    ['Make Call Without Reg', 'No'],
    ['NAT Mapping Enable / NAT Keep Alive Enable', 'Yes / Yes'],
    ['User ID / Auth ID (if separate)', account ? account.username : 'Any (e.g. retroweb)'],
    ['Password', account ? 'Use the password configured for this account (not displayed)' : 'Any, or leave blank'],
    ['Preferred Codec', primary],
    ['Second Preferred Codec', secondary],
    ['Use Pref Codec Only', 'Yes'],
    ['Silence Supp Enable', 'No'],
    ['Echo Canc Enable / Echo Canc Adapt Enable / Echo Supp Enable', 'No / No / No'],
    ['FAX CED Detect Enable / FAX CNG Detect Enable', 'No / No'],
    ['FAX Passthru Method', 'None'],
    ['FAX Process NSE', 'No (or select None for fax passthrough)'],
    ['Modem Line', 'Yes'],
    ['Network Jitter Level', 'High, Very High or Extremely High (depending on distance / network quality)'],
    ['Jitter Buffer Adjustment (adaptive jitter buffer)', 'No (fixed buffer)'],
    ['Call Waiting Serv', 'No'],
    ['Dial Plan', '(xx.)'],
  ];
}

function showAtaRecommendedSettings(index) {
  const settings = appStatus?.settings || {};
  const sip = settings.sip_server || {};
  const accounts = sip.accounts || [];
  const account = index === undefined ? null : accounts[index];
  if ((index === undefined && accounts.length) || (index !== undefined && !account)) return;
  const rows = ataRecommendedSettings(account, window.location.hostname, sip.bind_address, !!settings.modem_dsp?.alaw);
  document.getElementById('ataRecommendedBody').innerHTML = rows.map(([label, value]) =>
    `<tr><td>${esc(label)}</td><td>${esc(value)}</td></tr>`).join('');
  document.getElementById('ataRecommendedBox').style.display = '';
}

function closeAtaRecommendedSettings() {
  document.getElementById('ataRecommendedBox').style.display = 'none';
  document.getElementById('ataRecommendedBody').innerHTML = '';
}

function showAtaProfile(path) {
  const field = document.getElementById('ataProfileUrl');
  field.value = new URL(path, window.location.origin).href;
  document.getElementById('ataProfileBox').style.display = '';
  field.focus(); field.select();
}

async function ataProfile(index, action) {
  const account = appStatus?.settings?.sip_server?.accounts?.[index];
  if (!account) return;
  if (action !== 'get' && !confirm('This invalidates the existing provisioning URL. Continue?')) return;
  try {
    const res = await fetch('/_api/ata-provision', {method:'POST', headers:apiHeaders(),
      body:JSON.stringify({username:account.username, action})});
    const data = await res.json();
    if (!res.ok || !data.ok) throw new Error(data.error || 'Provisioning request failed');
    if (data.path) showAtaProfile(data.path);
    else {
      document.getElementById('ataProfileBox').style.display = 'none';
      document.getElementById('ataProfileUrl').value = '';
      showToast('Provisioning URL revoked');
    }
  } catch (e) { showToast(e.message); }
}

function addSipAccount() {
  const user = document.getElementById('sipAccountUser').value.trim();
  const pass = document.getElementById('sipAccountPass').value;
  if (!user) return showToast('Enter the adapter account user name');
  const s = appStatus.settings.sip_server = appStatus.settings.sip_server || {};
  s.accounts = s.accounts || [];
  if (s.accounts.some(a => a.username === user)) return showToast('That account already exists');
  s.accounts.push({ username: user, password: pass, realm: '' });
  document.getElementById('sipAccountUser').value = '';
  document.getElementById('sipAccountPass').value = '';
  renderSipAccounts(s.accounts);
  showToast('Account added — press Save SIP Settings to apply');
}

function deleteSipAccount(i) {
  const s = appStatus.settings.sip_server = appStatus.settings.sip_server || {};
  s.accounts = s.accounts || [];
  s.accounts.splice(i, 1);
  renderSipAccounts(s.accounts);
  showToast('Account removed — press Save SIP Settings to apply');
}

function renderSipLines(lines, sip) {
  const states = (sip && sip.lines) || [];
  const body = document.getElementById('sipLinesBody');
  body.innerHTML = lines.length ? lines.map((l, i) => {
    const st = states[i] || {};
    const state = l.enabled ? (st.detail || '…') : 'disabled';
    return `<tr><td>${l.enabled ? '✓' : ''}</td><td>${esc(l.label || '')}</td><td>${esc(l.server || '')}</td><td>${esc(l.username || '')}</td><td>${esc(l.attached_number || '')}</td><td>${esc(state)}</td><td><button class="win-btn" onclick="editSipLine(${i})">Edit</button> <button class="win-btn" onclick="deleteSipLine(${i})">Delete</button></td></tr>`;
  }).join('') : '<tr><td colspan="7">No external lines yet.</td></tr>';
}

function editSipLine(i) {
  const route = (appStatus?.settings?.sip_lines || [])[i]; if (!route) return;
  editingSipLine = i;
  document.getElementById('sipLineFormTitle').textContent = 'Edit external SIP line';
  document.getElementById('sipLineLabel').value = route.label || '';
  document.getElementById('sipLineServer').value = route.server || '';
  document.getElementById('sipLineUser').value = route.username || '';
  document.getElementById('sipLinePass').value = route.password || '';
  document.getElementById('sipLineRealm').value = route.realm || '';
  document.getElementById('sipLineNumber').value = route.attached_number || '';
  document.getElementById('sipLineAdvertise').value = route.advertise_address || '';
  document.getElementById('sipLineKeepaliveMethod').value = route.keepalive_method || 'register';
  document.getElementById('sipLineKeepaliveSeconds').value = route.keepalive_seconds ?? 60;
  document.getElementById('sipLineRegistrationSeconds').value = route.registration_seconds ?? 300;
  document.getElementById('sipLineRefreshSeconds').value = route.refresh_seconds ?? 280;
  document.getElementById('sipLineRegister').checked = route.register !== false;
  document.getElementById('sipLineEnabled').checked = route.enabled !== false;
}

function clearSipLineForm() {
  editingSipLine = null;
  document.getElementById('sipLineFormTitle').textContent = 'Add an external SIP line';
  for (const id of ['sipLineLabel', 'sipLineServer', 'sipLineUser', 'sipLinePass', 'sipLineRealm', 'sipLineNumber', 'sipLineAdvertise']) document.getElementById(id).value = '';
  document.getElementById('sipLineKeepaliveMethod').value = 'register';
  document.getElementById('sipLineKeepaliveSeconds').value = 60;
  document.getElementById('sipLineRegistrationSeconds').value = 300;
  document.getElementById('sipLineRefreshSeconds').value = 280;
  document.getElementById('sipLineRegister').checked = true;
  document.getElementById('sipLineEnabled').checked = true;
}

function saveSipLine() {
  const line = {
    label: document.getElementById('sipLineLabel').value.trim(),
    server: document.getElementById('sipLineServer').value.trim(),
    username: document.getElementById('sipLineUser').value.trim(),
    password: document.getElementById('sipLinePass').value,
    realm: document.getElementById('sipLineRealm').value.trim(),
    attached_number: document.getElementById('sipLineNumber').value.trim(),
    advertise_address: document.getElementById('sipLineAdvertise').value.trim(),
    register: document.getElementById('sipLineRegister').checked,
    enabled: document.getElementById('sipLineEnabled').checked,
    keepalive_method: document.getElementById('sipLineKeepaliveMethod').value,
    keepalive_seconds: parseInt(document.getElementById('sipLineKeepaliveSeconds').value || '60', 10),
    registration_seconds: parseInt(document.getElementById('sipLineRegistrationSeconds').value || '300', 10),
    refresh_seconds: parseInt(document.getElementById('sipLineRefreshSeconds').value || '280', 10),
  };
  if (!Number.isInteger(line.keepalive_seconds) || (line.keepalive_seconds !== 0 && (line.keepalive_seconds < 5 || line.keepalive_seconds > 300))) return showToast('Keep-alive interval must be zero or 5–300 seconds');
  if (!Number.isInteger(line.registration_seconds) || line.registration_seconds < 60 || line.registration_seconds > 86400) return showToast('Registration expiry must be 60–86400 seconds');
  if (!Number.isInteger(line.refresh_seconds) || line.refresh_seconds < 30 || line.refresh_seconds > line.registration_seconds) return showToast('Registration refresh must be between 30 seconds and the registration expiry');
  if (line.enabled && (!line.server || !line.username || !line.attached_number)) return showToast('An enabled line needs a provider server, an account user and an attached number or serial port');
  const lines = [...(appStatus?.settings?.sip_lines || [])];
  if (editingSipLine === null) lines.push(line); else lines[editingSipLine] = line;
  appStatus.settings.sip_lines = lines;
  renderSipLines(lines, appStatus.sip);
  clearSipLineForm();
  showToast('Line saved — press Save SIP Settings to apply');
}

function deleteSipLine(i) {
  const lines = [...(appStatus?.settings?.sip_lines || [])];
  if (!lines[i] || !confirm('Delete this external SIP line?')) return;
  lines.splice(i, 1);
  appStatus.settings.sip_lines = lines;
  renderSipLines(lines, appStatus.sip);
  showToast('Line deleted — press Save SIP Settings to apply');
}

function updateSipStatusLine(sip) {
  const el = document.getElementById('sipStatusLine');
  if (!el) return;
  const parts = [];
  const server = (sip && sip.server) || {};
  if (!server.enabled) parts.push('Inbound SIP server: disabled');
  else if (server.running) {
    let text = 'Inbound SIP server: listening on ' + server.listening;
    if (server.registered && server.registered.length) text += ' — registered: ' + server.registered.join(', ');
    if (server.calls) text += ' — ' + server.calls + ' call(s) up';
    parts.push(text);
  } else parts.push('Inbound SIP server: not running' + (server.detail ? ' (' + server.detail + ')' : ''));
  for (const line of (sip && sip.lines) || []) {
    parts.push('Line ' + (line.label || line.attached_number || '?') + ': ' + (line.detail || '—'));
  }
  el.textContent = parts.join('\n');
}

// Every category in the settings page carries its own save button. RetroWeb
// stores one settings document, so all of them commit the same global save --
// the point is that the control you just edited is never far from the way to
// keep it, and that a pending change is visible from wherever you are.
let settingsDirty = false;

function paintDirty(on) {
  settingsDirty = on;
  document.querySelectorAll('.save-sec').forEach(b => {
    const dot = b.querySelector('.dot');
    if (dot && !b.classList.contains('save-ok')) dot.textContent = on ? ' \u25cf' : '';
    if (on) b.setAttribute('data-unsaved', '1'); else b.removeAttribute('data-unsaved');
  });
}

// Only fields the global save commits may light the indicator: the file editor,
// the Wayback form and the password/token boxes are written by their own
// endpoints, so flagging them would promise a save that never happens.
function isSettingsField(t) {
  if (!t || !t.closest) return false;
  if (t.closest('#tab-editor') || t.closest('#tab-wayback')) return false;
  if (t.type === 'password' || t.type === 'file') return false;
  return !!t.closest('.panel');
}

document.addEventListener('input', e => { if (!settingsDirty && isSettingsField(e.target)) paintDirty(true); }, true);
document.addEventListener('change', e => { if (!settingsDirty && isSettingsField(e.target)) paintDirty(true); }, true);

async function saveFromSection(btn) {
  const kind = btn.getAttribute('data-save') || 'global';
  btn.disabled = true;
  let ok = false;
  try {
    if (kind === 'feeds') ok = await saveFeedsSettings();
    else ok = await saveGlobalSettings();
  } catch (e) {
    showToast('Could not save: ' + e.message);
  } finally {
    btn.disabled = false;
  }
  if (ok) {
    paintDirty(false);
    btn.classList.add('save-ok');
    const dot = btn.querySelector('.dot');
    if (dot) dot.textContent = ' \u2713';
    setTimeout(() => {
      btn.classList.remove('save-ok');
      if (dot && !settingsDirty) dot.textContent = '';
      paintDirty(settingsDirty);
    }, 1500);
  }
  return ok;
}

async function saveFeedsSettings() {
  if (!feedData) await loadFeedsTab();
  if (!feedData) { showToast('Feed list is still loading...'); return false; }
  await saveFeedsPayload(feedData.feeds || []);
  return true;
}

async function saveGlobalSettings() {
  if (!appStatus) return;
  const s = { ...appStatus.settings };
  delete s.modem_custom_dials;
  s.emulated_startpages = Array.from(document.querySelectorAll('.sp-chk')).filter(c => c.checked).map(c => c.value);
  s.default_startpage = document.getElementById('cfgDefaultStartpage').value;
  s.pipeline_order = document.getElementById('cfgPipelineOrder').value.split(',').map(x => x.trim()).filter(Boolean);
  s.protoweb_proxy = document.getElementById('cfgProtowebProxy').value.trim();
  s.protoweb_search_enabled = document.getElementById('cfgProtoSearch').checked;
  s.browservice_enabled = document.getElementById('cfgBrowservice').checked;
  s.modem_profile = document.getElementById('cfgModemProfile').value;
  const selectedEra = document.getElementById('eraSelect').value;
  s.auto_era = selectedEra === 'auto';
  if (selectedEra !== 'auto') s.default_era = selectedEra;
  s.default_mode = document.getElementById('modeSelect').value;
  s.https_interception_enabled = document.getElementById('cfgHttpsMitm').checked;
  s.https_sslv3_enabled = document.getElementById('cfgHttpsSslv3').checked;
  s.https_export40_enabled = document.getElementById('cfgHttpsExport40').checked;
  s.virtual_modem_enabled = document.getElementById('cfgModemEnabled').checked;
  s.modem_dial_sound_enabled = document.getElementById('cfgModemSound').checked;
  s.retro_services_only = document.getElementById('cfgRetroServicesOnly').checked;
  s.ppp_external_mail_enabled = document.getElementById('cfgPppExternalMail').checked;
  s.ppp_external_messenger_enabled = document.getElementById('cfgPppExternalMessenger').checked;
  s.modem_serial_port = document.getElementById('cfgModemPort').value.trim();
  s.modem_baud_rate = parseInt(document.getElementById('cfgModemBaud').value || '115200', 10);
  s.modem_link_profile = document.getElementById('cfgModemLinkProfile').value;
  s.dial_plan = {
    serial_fallback: document.getElementById('cfgSerialFallback').value.trim(),
    sip_fallback: document.getElementById('cfgSipFallback').value.trim()
  };
  s.weather_city = document.getElementById('cfgWeatherCity').value.trim();
  var swf = document.getElementById('cfgWeatherFromIp'); if (swf) s.weather_from_ip = swf.checked;
  var stf = document.getElementById('cfgTrustForwarded'); if (stf) s.trust_forwarded_headers = stf.checked;

  // SIP dial-up gateway.
  const srv = { ...(s.sip_server || {}) };
  srv.enabled = document.getElementById('cfgSipEnabled').checked;
  srv.bind_address = document.getElementById('cfgSipBind').value.trim() || '0.0.0.0:5060';
  srv.advertise_address = document.getElementById('cfgSipAdvertise').value.trim();
  srv.nat_traversal = document.getElementById('cfgSipNat').checked;
  srv.realm = document.getElementById('cfgSipRealm').value.trim() || 'retroweb';
  srv.rtp_port_start = parseInt(document.getElementById('cfgSipRtpStart').value || '10000', 10);
  srv.rtp_port_end = parseInt(document.getElementById('cfgSipRtpEnd').value || '10100', 10);
  srv.ring_timeout_seconds = parseInt(document.getElementById('cfgSipRing').value || '30', 10);
  srv.enable_tcp = document.getElementById('cfgSipTcp').checked;
  s.sip_server = srv;
  const dsp = { ...(s.modem_dsp || {}) };
  dsp.enabled = document.getElementById('cfgDspEnabled').checked;
  dsp.alaw = document.getElementById('cfgDspAlaw').checked;
  const pcm = Number(document.getElementById('cfgDspPcm').value);
  const oldMask = Number(dsp.modulations ?? 2063);
  const oldPcm = oldMask & 32 ? 48 : oldMask & 16 ? 16 : 0;
  if (pcm !== oldPcm) {
    // When enabling PCM, keep the conventional fallback ladder.
    dsp.modulations = ((oldMask || 2063) & ~48) | pcm | (pcm ? 2063 : 0);
  }
  dsp.max_down_bps = parseInt(document.getElementById('cfgDspMaxDown').value || '33600', 10);
  dsp.max_up_bps = parseInt(document.getElementById('cfgDspMaxUp').value || '33600', 10);
  dsp.rx_gain_permille = parseInt(document.getElementById('cfgDspRxGain').value || '1000', 10);
  dsp.pcm_rx_gain_permille = parseInt(document.getElementById('cfgDspPcmRxGain').value || '1000', 10);
  s.modem_dsp = dsp;

  try {
    const res = await fetch('/_api/settings', {
      method: 'POST', headers: apiHeaders(), body: JSON.stringify(s)
    });
    const data = await res.json();
    if (!res.ok || !data.ok) {
      showToast('Error: ' + (data.error || 'Could not save settings'));
      return false;
    }
    showToast('Saved RetroWeb configuration!');
    paintDirty(false);
    refreshStatus();
    return true;
  } catch (error) {
    showToast('Could not save settings: ' + error.message);
    return false;
  }
}

async function addDomainRule() {
  if (!appStatus) return;
  const domain = document.getElementById('ruleDomain').value.trim().toLowerCase().replace(/^https?:\/\//, '').replace(/\/.*$/, '');
  if (!domain) return showToast('Enter a domain name');
  const rule = {
    domain,
    mode: document.getElementById('ruleMode').value,
    target_domain: document.getElementById('ruleTargetDomain').value.trim() || null,
    upstream_ip: document.getElementById('ruleUpstreamIp').value.trim() || null,
    docker_site: document.getElementById('ruleDockerSite').value || null,
    era: document.getElementById('ruleEra').value.trim() || '1997',
    category: document.getElementById('ruleCat').value.trim() || 'General Directory',
    title: document.getElementById('ruleTitle').value.trim() || domain
  };
  if (rule.mode === 'map' && !rule.target_domain) return showToast('Enter the destination domain for map mode');
  if (rule.mode === 'map' && rule.docker_site) return showToast('Map mode cannot be combined with a Docker site');
  const previous = appStatus.settings.domain_rules;
  const list = previous.filter(r => r.domain.toLowerCase() !== domain);
  list.unshift(rule);
  appStatus.settings.domain_rules = list;
  if (!await saveGlobalSettings()) { appStatus.settings.domain_rules = previous; return; }
  document.getElementById('ruleDomain').value = '';
  document.getElementById('ruleUpstreamIp').value = '';
  document.getElementById('ruleTargetDomain').value = '';
  document.getElementById('ruleDockerSite').value = '';
  document.getElementById('ruleTitle').value = '';
}

function editDomainRule(idx) {
  if (!appStatus) return;
  const r = (appStatus.settings.domain_rules || [])[idx];
  if (!r) return;
  document.getElementById('ruleDomain').value = r.domain || '';
  document.getElementById('ruleMode').value = r.mode || 'wayback';
  document.getElementById('ruleUpstreamIp').value = r.upstream_ip || '';
  document.getElementById('ruleTargetDomain').value = r.target_domain || '';
  document.getElementById('ruleDockerSite').value = r.docker_site || '';
  document.getElementById('ruleEra').value = r.era || '1997';
  document.getElementById('ruleCat').value = r.category || 'General Directory';
  document.getElementById('ruleTitle').value = r.title || '';
  document.getElementById('ruleDomain').focus();
  showToast('Edit the rule above, then click Add / Update Rule');
}

async function removeDomainRule(idx) {
  if (!appStatus) return;
  appStatus.settings.domain_rules.splice(idx, 1);
  await saveGlobalSettings();
}

function esc(s) {
  return String(s ?? '').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');
}
function escAttr(s) {
  return String(s ?? '').replace(/\\/g,'\\\\').replace(/'/g,"\\'");
}

refreshStatus();
</script>
</body>
</html>
"##);

#[derive(Deserialize)]
struct SaveFilePayload {
    domain: String,
    path: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    base64: Option<String>,
}

#[derive(Deserialize)]
struct DeleteFilePayload {
    domain: String,
    path: String,
}

#[derive(Deserialize)]
struct WaybackScanPayload {
    domain: String,
    #[serde(default = "default_wb_era")]
    era: String,
    #[serde(default = "default_wb_limit")]
    limit: usize,
}

#[derive(Deserialize)]
struct WaybackImportPayload {
    domain: String,
    #[serde(default = "default_wb_era")]
    era: String,
    #[serde(default = "default_wb_limit")]
    max_pages: usize,
}

#[derive(Deserialize)]
struct ForkPayload {
    domain: String,
}

#[derive(Deserialize)]
struct SaveFeedsPayload {
    #[serde(default = "default_refresh_mins")]
    rss_refresh_minutes: u64,
    rss_feeds: Vec<RssFeedSource>,
}

fn default_refresh_mins() -> u64 {
    15
}

fn default_wb_era() -> String {
    "1997".to_string()
}

fn default_wb_limit() -> usize {
    15
}

pub async fn handle_web_ui_or_api(
    state: &AppState,
    path_and_query: &str,
    req: &ParsedRequest,
) -> HttpResponse {
    let (path, query) = path_and_query
        .split_once('?')
        .unwrap_or((path_and_query, ""));
    let params = parse_query_params(query);

    match (req.method.as_str(), path) {
        ("GET" | "HEAD", "/") | ("GET" | "HEAD", "/_admin") | ("GET" | "HEAD", "/_admin/") => {
            HttpResponse::ok("text/html; charset=utf-8", studio_shell(state, req), "web-studio")
        }
        ("GET" | "HEAD", "/favicon.ico") => HttpResponse::ok(
            "image/gif",
            crate::img_retro::render_icon_16x16_gif("sun"),
            "web-studio",
        ),
        ("GET", "/_api/status") => {
            let mut settings = state.settings.read().await.clone();
            redact_settings(&mut settings);
            let details = state.status_details.snapshot(state, params.get("refresh").is_some_and(|v| v == "1")).await;
            let details_ready = serde_json::json!({
                "cache": details.cache.is_some(), "local_sites": details.local.is_some(),
                "serial_ports": details.serial.is_some(), "mail_accounts": details.accounts.is_some(),
                "dynamic_sites": details.dynamic.is_some(), "docker_sites": details.docker.is_some()
            });
            let details_pending = details.refreshing || details.cache.is_none() || details.local.is_none() || details.serial.is_none() || details.accounts.is_none() || details.dynamic.is_none() || details.docker.is_none();
            let recent_logs: Vec<_> = state.recent_logs.read().await.iter().cloned().collect();
            let rss_article_count = state.rss_articles.read().await.len();
            let mail_ports = state.mail_store.active_ports.read().await.clone();

            let payload = serde_json::json!({
                "ok": true,
                "host_os": host_os_label(),
                "listen_addr": state.listen_addr,
                "serial_ports": details.serial,
                "status_details_ready": details_ready,
                "status_details_pending": details_pending,
                "auth_required": !state.admin_password().is_empty(),
                "auth_ok": matches!(check_admin_auth(state, req), Ok(())),
                "settings": settings,
                "sip": state.sip_status.lock().ok().map(|status| status.clone()).unwrap_or_default(),
                "browservice_runtime": state.browservice.runtime_label(),
                "mail_ports": mail_ports,
                "mail_accounts": details.accounts,
                "dynamic_sites": details.dynamic,
                "docker_sites": details.docker,
                "rss_article_count": rss_article_count,
                "cache": details.cache,
                "local_sites": details.local,
                "recent_logs": recent_logs,
                "stats": {
                    "total_requests": state.stats.total_requests.load(Ordering::Relaxed),
                    "forward_proxy_requests": state.stats.forward_proxy_requests.load(Ordering::Relaxed),
                    "web_portal_requests": state.stats.web_portal_requests.load(Ordering::Relaxed),
                    "startpage_hits": state.stats.startpage_hits.load(Ordering::Relaxed),
                    "webmail_hits": state.stats.webmail_hits.load(Ordering::Relaxed),
                    "dynamic_site_hits": state.stats.dynamic_site_hits.load(Ordering::Relaxed),
                    "local_hits": state.stats.local_hits.load(Ordering::Relaxed),
                    "protoweb_hits": state.stats.protoweb_hits.load(Ordering::Relaxed),
                    "cache_search": state.search_index.status(),
                    "wayback_cache_hits": state.stats.wayback_cache_hits.load(Ordering::Relaxed),
                    "wayback_fetches": state.stats.wayback_fetches.load(Ordering::Relaxed),
                    "browservice_hits": state.stats.browservice_hits.load(Ordering::Relaxed),
                    "live_passthroughs": state.stats.live_passthroughs.load(Ordering::Relaxed),
                    "docker_site_hits": state.stats.docker_site_hits.load(Ordering::Relaxed),
                    "bytes_served": state.stats.bytes_served.load(Ordering::Relaxed),
                }
            });
            HttpResponse::json(&payload)
        }
        ("GET", "/_api/bots") => {
            if let Err(resp) = check_admin_auth(state, req) { return resp; }
            let bots: Vec<_> = state.bots.list().await.into_iter().map(|bot| serde_json::json!({
                "email": bot.email, "url": bot.url, "model": bot.model,
                "has_api_key": !bot.api_key.is_empty(), "sampling": bot.sampling,
                "character_name": bot.character.as_ref().map(crate::character_cards::name), "has_avatar": bot.avatar_png.is_some(),
            })).collect();
            HttpResponse::json(&serde_json::json!({"ok": true, "bots": bots}))
        }
        ("POST", "/_api/bots") => {
            if let Err(resp) = check_admin_auth(state, req) { return resp; }
            let bot = match serde_json::from_slice::<crate::bots::BotConfig>(&req.body) {
                Ok(bot) => bot,
                Err(_) => return HttpResponse::error_json(400, "Bad Request", "invalid bot settings"),
            };
            if state.mail_store.account_exists(bot.email.trim()).await {
                return HttpResponse::error_json(409, "Conflict", "This address belongs to an existing local mail account");
            }
            match state.bots.upsert(bot).await {
                Ok(()) => HttpResponse::json(&serde_json::json!({"ok": true})),
                Err(error) => HttpResponse::error_json(400, "Bad Request", error.to_string()),
            }
        }
        ("POST", "/_api/bots/card") => {
            if let Err(resp) = check_admin_auth(state, req) { return resp; }
            let Some(email) = params.get("email") else { return HttpResponse::error_json(400, "Bad Request", "Bot email is required"); };
            match state.bots.set_character_png(email, &req.body).await {
                Ok(card) => HttpResponse::json(&serde_json::json!({"ok": true, "name": crate::character_cards::name(&card), "warnings": crate::character_cards::warnings(&card)})),
                Err(error) => HttpResponse::error_json(400, "Bad Request", error.to_string()),
            }
        }
        ("POST", "/_api/bots/card/remove") => {
            if let Err(resp) = check_admin_auth(state, req) { return resp; }
            #[derive(Deserialize)] struct RemoveCard { email: String }
            let payload = match serde_json::from_slice::<RemoveCard>(&req.body) {
                Ok(value) => value,
                Err(_) => return HttpResponse::error_json(400, "Bad Request", "Bot email is required"),
            };
            match state.bots.set_character(&payload.email, None).await {
                Ok(()) => HttpResponse::json(&serde_json::json!({"ok": true})),
                Err(error) => HttpResponse::error_json(400, "Bad Request", error.to_string()),
            }
        }
        ("POST", "/_api/bots/remove") => {
            if let Err(resp) = check_admin_auth(state, req) { return resp; }
            #[derive(Deserialize)]
            struct RemoveBot { email: String }
            let payload = match serde_json::from_slice::<RemoveBot>(&req.body) {
                Ok(payload) => payload,
                Err(_) => return HttpResponse::error_json(400, "Bad Request", "invalid bot address"),
            };
            match state.bots.remove(&payload.email).await {
                Ok(()) => HttpResponse::json(&serde_json::json!({"ok": true})),
                Err(error) => HttpResponse::error_json(500, "Internal Server Error", error.to_string()),
            }
        }
        ("GET", "/_api/feeds") => {
            let mut settings = state.settings.read().await.clone();
            redact_settings(&mut settings);
            let statuses = state.rss_feed_status.read().await.clone();
            let articles = state.rss_articles.read().await.clone();
            HttpResponse::json(&serde_json::json!({
                "ok": true,
                "rss_refresh_minutes": settings.rss_refresh_minutes,
                "feeds": settings.rss_feeds,
                "statuses": statuses,
                "articles": articles,
            }))
        }
        ("POST", "/_api/feeds") => {
            if let Err(resp) = check_admin_auth(state, req) {
                return resp;
            }
            let Ok(inc) = serde_json::from_slice::<SaveFeedsPayload>(&req.body) else {
                return HttpResponse::error_json(400, "Bad Request", "invalid feeds JSON");
            };
            {
                let mut cur = state.settings.write().await;
                cur.rss_refresh_minutes = inc.rss_refresh_minutes.clamp(1, 1440);
                cur.rss_feeds = inc.rss_feeds;
            }
            if let Err(e) = state.persist_settings().await { return HttpResponse::error_json(500, "Internal Server Error", format!("Could not save configuration: {e}")); }
            let count = refresh_all_feeds(state, true).await;
            HttpResponse::json(&serde_json::json!({ "ok": true, "article_count": count }))
        }
        ("POST", "/_api/feeds/refresh") => {
            if let Err(resp) = check_admin_auth(state, req) {
                return resp;
            }
            let count = refresh_all_feeds(state, true).await;
            HttpResponse::json(&serde_json::json!({ "ok": true, "article_count": count }))
        }
        ("POST", "/_api/modem-routes") => {
            if let Err(resp) = check_admin_auth(state, req) { return resp; }
            let routes = match serde_json::from_slice::<Vec<DialProgramRoute>>(&req.body) {
                Ok(routes) if routes.len() <= 128 => routes,
                _ => return HttpResponse::error_json(400, "Bad Request", "Invalid phone-number list"),
            };
            let mut routes = routes;
            let mut cur = state.settings.write().await;
            // Passwords are never sent to the client; a blank password means
            // "keep the stored one".
            for route in &mut routes {
                if route.sip_trunk.password.is_empty() {
                    if let Some(old) = cur
                        .modem_custom_dials
                        .iter()
                        .find(|old| old.dial_number == route.dial_number)
                    {
                        route.sip_trunk.password = old.sip_trunk.password.clone();
                    }
                }
            }
            for (i, route) in routes.iter().enumerate() {
                // Preserve old-format and previously saved entries exactly, even if they
                // were unreachable legacy routes. Only validate additions/changes.
                if cur.modem_custom_dials.contains(route) { continue; }
                let number = route.dial_number.trim();
                if number.is_empty() || number.len()>64 || !number.bytes().all(|b| b.is_ascii_digit()) || matches!(number,"1"|"2"|"3"|"4") || crate::bbs::is_bbs_number(number) || route.command.trim().is_empty() || route.command.len()>4096 || route.label.len()>120 || !matches!(route.route_type.as_str(),"program"|"console"|"telnet"|"sip"|"serial") || routes.iter().enumerate().any(|(j,r)| i!=j && r.dial_number.trim()==number) {
                    return HttpResponse::error_json(400, "Bad Request", "Invalid, duplicate, or reserved phone number or destination");
                }
                let trunk = &route.sip_trunk;
                if trunk.multilink_count.is_some_and(|n| !(1..=8).contains(&n)) {
                    return HttpResponse::error_json(400, "Bad Request", "MLPPP link count must be 1–8 or empty");
                }
                if trunk.server.len() > 256 || trunk.username.len() > 120 || trunk.password.len() > 256 || trunk.realm.len() > 256 {
                    return HttpResponse::error_json(400, "Bad Request", "Invalid SIP account details");
                }
                if route.route_type == "sip" && trunk.is_set() && trunk.username.trim().is_empty() {
                    return HttpResponse::error_json(400, "Bad Request", "A SIP provider needs an account user name");
                }
                if route.route_type == "serial" && crate::modem_inbound::serial_target(&route.command).is_none() {
                    return HttpResponse::error_json(400, "Bad Request", "Invalid serial port (use a COM port or /dev/ device)");
                }
                if route.route_type == "telnet" && !crate::modem_telnet::valid_target(&route.command) {
                    return HttpResponse::error_json(400, "Bad Request", "Invalid Telnet host or port");
                }
            }
            cur.modem_custom_dials = routes;
            drop(cur);
            if let Err(e) = state.persist_settings().await { return HttpResponse::error_json(500, "Internal Server Error", format!("Could not save phone numbers: {e}")); }
            HttpResponse::json(&serde_json::json!({ "ok": true }))
        }
        ("POST", "/_api/ata-provision") => {
            // Profiles contain the saved SIP password. Issue links only to an
            // authenticated LAN operator, not to an unauthenticated status client.
            if state.admin_password().is_empty() {
                return HttpResponse::error_json(403, "Forbidden", "Set an admin password before issuing private ATA provisioning URLs");
            }
            if let Err(resp) = check_admin_auth(state, req) { return resp; }
            #[derive(Deserialize)]
            struct Request { username: String, action: String }
            let Ok(inc) = serde_json::from_slice::<Request>(&req.body) else {
                return HttpResponse::error_json(400, "Bad Request", "Expected adapter username and action");
            };
            if !matches!(inc.action.as_str(), "get" | "rotate" | "revoke") || inc.username.trim().is_empty() {
                return HttpResponse::error_json(400, "Bad Request", "Invalid ATA provisioning request");
            }
            if state.settings.read().await.sip_server.accounts.iter().filter(|a| a.username.trim() == inc.username.trim()).count() != 1 {
                return HttpResponse::error_json(400, "Bad Request", "Select a unique saved adapter account (save SIP settings first)");
            }
            match state.update_ata_provision_token(inc.username.trim(), &inc.action).await {
                Ok(token) => HttpResponse::json(&serde_json::json!({"ok": true, "path": token.map(|t| format!("{}{t}.xml", crate::ata_provision::PROFILE_PREFIX))}))
                    .with_header("Cache-Control", "no-store, private"),
                Err(_) => HttpResponse::error_json(500, "Internal Server Error", "Could not save ATA provisioning settings"),
            }
        }
        ("POST", "/_api/admin-token") => {
            // Being unlocked is enough: reaching this already proved the caller
            // holds the current password. With none configured yet, the LAN
            // boundary in proxy.rs is what authorises setting the first one.
            if let Err(resp) = check_admin_auth(state, req) {
                return resp;
            }
            #[derive(Deserialize)]
            struct TokenChange {
                #[serde(default)]
                token: String,
            }
            let inc = match serde_json::from_slice::<TokenChange>(&req.body) {
                Ok(inc) => inc,
                Err(_) => return HttpResponse::error_json(400, "Bad Request", "expected a JSON object with token".to_string()),
            };
            let token = inc.token.trim().to_string();
            state.set_admin_password(&token);
            if let Err(e) = state.persist_settings().await {
                return HttpResponse::error_json(500, "Internal Server Error", format!("Could not save the admin password: {e}"));
            }
            HttpResponse::ok(
                "application/json",
                serde_json::json!({ "ok": true, "auth_required": !token.is_empty() })
                    .to_string()
                    .into_bytes(),
                "admin-token",
            )
        }
        ("POST", "/_api/settings") => {
            if let Err(resp) = check_admin_auth(state, req) {
                return resp;
            }
            #[derive(Deserialize)]
            struct IncomingSettings {
                #[serde(default)]
                default_startpage: Option<String>,
                #[serde(default)]
                emulated_startpages: Option<Vec<String>>,
                #[serde(default)]
                pipeline_order: Option<Vec<String>>,
                #[serde(default)]
                protoweb_proxy: Option<String>,
                #[serde(default)]
                browservice_enabled: Option<bool>,
                #[serde(default)]
                protoweb_search_enabled: Option<bool>,
                default_mode: RoutingMode,
                default_era: String,
                #[serde(default)]
                auto_era: Option<bool>,
                modem_profile: ModemProfile,
                #[serde(default)]
                virtual_modem_enabled: Option<bool>,
                #[serde(default)]
                modem_dial_sound_enabled: Option<bool>,
                retro_services_only: Option<bool>,
                ppp_external_mail_enabled: Option<bool>,
                ppp_external_messenger_enabled: Option<bool>,
                #[serde(default)]
                modem_serial_port: Option<String>,
                #[serde(default)]
                modem_baud_rate: Option<u32>,
                #[serde(default)]
                modem_link_profile: Option<ModemProfile>,
                #[serde(default)]
                modem_impairments_auto: Option<bool>,
                #[serde(default)]
                modem_latency_ms: Option<u32>,
                #[serde(default)]
                modem_loss_percent: Option<u8>,
                #[serde(default)]
                modem_custom_dials: Option<Vec<DialProgramRoute>>,
                #[serde(default)]
                dial_plan: Option<IncomingDialFallbacks>,
                #[serde(default)]
                https_interception_enabled: bool,
                #[serde(default = "default_https_sslv3_enabled")]
                https_sslv3_enabled: bool,
                #[serde(default)]
                https_export40_enabled: Option<bool>,
                weather_city: String,
                #[serde(default)]
                weather_lat: Option<f64>,
                #[serde(default)]
                weather_lon: Option<f64>,
                #[serde(default)]
                weather_from_ip: Option<bool>,
                #[serde(default)]
                trust_forwarded_headers: Option<bool>,
                #[serde(default)]
                weather_fallback_city: Option<String>,
                #[serde(default)]
                domain_rules: Vec<DomainRule>,
                #[serde(default)]
                sip_server: Option<crate::config::SipServerSettings>,
                #[serde(default)]
                sip_lines: Option<Vec<crate::config::SipLineSettings>>,
                #[serde(default)]
                modem_dsp: Option<crate::config::ModemDspSettings>,
            }
            #[derive(serde::Deserialize)]
            struct IncomingDialFallbacks {
                serial_fallback: Option<String>,
                sip_fallback: Option<String>,
            }
            let inc = match serde_json::from_slice::<IncomingSettings>(&req.body) {
                Ok(settings) => settings,
                Err(error) => {
                    return HttpResponse::error_json(
                        400,
                        "Bad Request",
                        format!("invalid settings JSON: {error}"),
                    );
                }
            };
            for rule in &inc.domain_rules {
                if rule.mode == crate::config::DomainMode::Map &&
                    (rule.target_domain.is_none() || rule.docker_site.as_deref().is_some_and(|s| !s.trim().is_empty()) ||
                     rule.domain.parse::<crate::domain_map::DomainName>().is_err()) {
                    return HttpResponse::error_json(400, "Bad Request", "Map mode requires valid source and destination domain names and cannot use a Docker site");
                }
            }
            if let Some(sip_server) = &inc.sip_server {
                let bind = sip_server.bind_address.trim();
                if !bind.is_empty() && bind.parse::<std::net::SocketAddr>().is_err() {
                    return HttpResponse::error_json(400, "Bad Request", "the SIP listen address must look like 0.0.0.0:5060");
                }
                if let Some(advertise) = sip_server.advertise_address.trim().parse::<std::net::Ipv4Addr>().ok() {
                    let _ = advertise;
                } else if !sip_server.advertise_address.trim().is_empty() {
                    return HttpResponse::error_json(400, "Bad Request", "the SIP public IP must be an IPv4 address");
                }
            }
            if let Some(lines) = &inc.sip_lines {
                if lines.len() > 8 {
                    return HttpResponse::error_json(400, "Bad Request", "at most 8 external SIP lines");
                }
                for line in lines {
                    if line.enabled
                        && (line.server.trim().is_empty()
                            || line.username.trim().is_empty()
                            || line.attached_number.trim().is_empty())
                    {
                        return HttpResponse::error_json(
                            400,
                            "Bad Request",
                            "an enabled SIP line needs a provider server, an account user and an attached number or serial port",
                        );
                    }
                    if crate::modem_inbound::looks_like_serial_target(&line.attached_number)
                        && crate::modem_inbound::serial_target(&line.attached_number).is_none() {
                        return HttpResponse::error_json(400, "Bad Request", "Invalid attached serial port");
                    }
                    if !line.advertise_address.trim().is_empty()
                        && line.advertise_address.trim().parse::<std::net::Ipv4Addr>().is_err()
                    {
                        return HttpResponse::error_json(400, "Bad Request", "the line's public IP must be an IPv4 address");
                    }
                }
            }
            {
                let mut cur = state.settings.write().await;
                if let Some(sp) = inc.default_startpage.filter(|s| !s.trim().is_empty()) {
                    cur.default_startpage = sp;
                }
                cur.emulated_startpages = inc
                    .emulated_startpages
                    .unwrap_or_else(default_emulated_startpages);
                if let Some(raw_pipe) = inc.pipeline_order {
                    let parsed_pipe: Vec<PipelineStage> = raw_pipe
                        .iter()
                        .filter_map(|s| PipelineStage::from_str_loose(s))
                        .collect();
                    cur.pipeline_order = if parsed_pipe.is_empty() {
                        default_pipeline_order()
                    } else {
                        parsed_pipe
                    };
                }
                if let Some(pw) = inc.protoweb_proxy {
                    cur.protoweb_proxy = pw;
                }
                if let Some(enabled) = inc.protoweb_search_enabled {
                    cur.protoweb_search_enabled = enabled;
                }
                if let Some(bv) = inc.browservice_enabled {
                    cur.browservice_enabled = bv;
                }
                cur.default_mode = inc.default_mode;
                cur.default_era = sanitize_era(&inc.default_era);
                if let Some(auto) = inc.auto_era { cur.auto_era = auto; }
                cur.modem_profile = inc.modem_profile;
                if let Some(enabled) = inc.virtual_modem_enabled {
                    cur.virtual_modem_enabled = enabled;
                }
                if let Some(enabled) = inc.modem_dial_sound_enabled {
                    cur.modem_dial_sound_enabled = enabled;
                }
                if let Some(enabled) = inc.retro_services_only {
                    cur.retro_services_only = enabled;
                }
                if let Some(enabled) = inc.ppp_external_mail_enabled {
                    cur.ppp_external_mail_enabled = enabled;
                }
                if let Some(enabled) = inc.ppp_external_messenger_enabled {
                    cur.ppp_external_messenger_enabled = enabled;
                }
                if let Some(port) = inc.modem_serial_port {
                    cur.modem_serial_port = port.trim().chars().take(256).collect();
                }
                if let Some(baud) = inc.modem_baud_rate {
                    cur.modem_baud_rate = baud.clamp(1200, 921_600);
                }
                if let Some(profile) = inc.modem_link_profile { cur.modem_link_profile = profile; }
                if let Some(auto) = inc.modem_impairments_auto { cur.modem_impairments_auto = auto; }
                if let Some(latency) = inc.modem_latency_ms {
                    cur.modem_latency_ms = latency.min(2_000);
                }
                if let Some(loss) = inc.modem_loss_percent {
                    cur.modem_loss_percent = loss.min(10);
                }
                if let Some(fallbacks) = inc.dial_plan {
                    if let Some(number) = fallbacks.serial_fallback {
                        cur.dial_plan.serial_fallback = number.trim().chars().take(64).collect();
                    }
                    if let Some(number) = fallbacks.sip_fallback {
                        cur.dial_plan.sip_fallback = number.trim().chars().take(64).collect();
                    }
                }
                if let Some(mut routes) = inc.modem_custom_dials {
                    // Blank password keeps the stored one: passwords are
                    // never sent to the client.
                    for route in &mut routes {
                        if route.sip_trunk.password.is_empty() {
                            if let Some(old) = cur
                                .modem_custom_dials
                                .iter()
                                .find(|old| old.dial_number == route.dial_number)
                            {
                                route.sip_trunk.password = old.sip_trunk.password.clone();
                            }
                        }
                    }
                    cur.modem_custom_dials = routes
                        .into_iter()
                        .filter_map(|mut route| {
                            route.dial_number = route.dial_number.trim().chars().take(64).collect();
                            route.command = route.command.trim().chars().take(4096).collect();
                            route.label = route.label.trim().chars().take(120).collect();
                            (!route.dial_number.is_empty() && !route.command.is_empty())
                                .then_some(route)
                        })
                        .take(128)
                        .collect();
                }
                cur.https_interception_enabled = inc.https_interception_enabled;
                cur.https_sslv3_enabled = inc.https_sslv3_enabled;
                if let Some(enabled) = inc.https_export40_enabled { cur.https_export40_enabled = enabled; }
                cur.weather_city = inc.weather_city;
                if let Some(lat) = inc.weather_lat { cur.weather_lat = lat; }
                if let Some(lon) = inc.weather_lon { cur.weather_lon = lon; }
                if let Some(on) = inc.weather_from_ip { cur.weather_from_ip = on; }
                if let Some(on) = inc.trust_forwarded_headers { cur.trust_forwarded_headers = on; }
                if let Some(city) = inc.weather_fallback_city { cur.weather_fallback_city = city; }
                cur.domain_rules = inc.domain_rules;
                if let Some(mut sip_server) = inc.sip_server {
                    sip_server
                        .accounts
                        .retain(|account| !account.username.trim().is_empty());
                    // Blank password keeps the stored one: passwords are
                    // never sent to the client.
                    for account in &mut sip_server.accounts {
                        if account.password.is_empty() {
                            if let Some(old) = cur
                                .sip_server
                                .accounts
                                .iter()
                                .find(|old| old.username == account.username)
                            {
                                account.password = old.password.clone();
                            }
                        }
                    }
                    cur.sip_server = sip_server;
                    // Removing an account permanently invalidates its old link.
                    let users: std::collections::HashSet<String> = cur.sip_server.accounts.iter().map(|a| a.username.trim().chars().take(120).collect()).collect();
                    cur.ata_provision_tokens.retain(|username, _| users.contains(username));
                }
                if let Some(lines) = inc.sip_lines {
                    let lines: Vec<crate::config::SipLineSettings> = lines
                        .into_iter()
                        .map(|mut line| {
                            if line.password.is_empty() {
                                if let Some(old) = cur.sip_lines.iter().find(|old| {
                                    old.server == line.server && old.username == line.username
                                }) {
                                    line.password = old.password.clone();
                                }
                            }
                            line
                        })
                        .collect();
                    cur.sip_lines = lines;
                }
                if let Some(dsp) = inc.modem_dsp {
                    cur.modem_dsp = dsp;
                }
                crate::modem_sip::apply_settings(&mut cur);
            }
            if let Err(e) = state.persist_settings().await { return HttpResponse::error_json(500, "Internal Server Error", format!("Could not save configuration: {e}")); }
            HttpResponse::json(&serde_json::json!({ "ok": true }))
        }
        ("GET", "/_api/sites") => {
            let sites = list_local_sites(&state.data_dir).await;
            HttpResponse::json(&serde_json::json!({ "ok": true, "sites": sites }))
        }
        ("GET", "/_api/sites/files") => {
            let domain = params.get("domain").map(|s| s.as_str()).unwrap_or("");
            match list_site_files(&state.data_dir, domain) {
                Ok(files) => HttpResponse::json(&serde_json::json!({ "ok": true, "files": files })),
                Err(e) => HttpResponse::error_json(400, "Bad Request", e.to_string()),
            }
        }
        ("GET", "/_api/sites/file") => {
            let domain = params.get("domain").map(|s| s.as_str()).unwrap_or("");
            let rel = params
                .get("path")
                .map(|s| s.as_str())
                .unwrap_or("index.html");
            match read_site_text_file(&state.data_dir, domain, rel).await {
                Ok(content) => HttpResponse::json(&serde_json::json!({
                    "ok": true,
                    "domain": domain,
                    "path": rel,
                    "content": content,
                })),
                Err(e) => HttpResponse::error_json(404, "Not Found", e.to_string()),
            }
        }
        ("POST", "/_api/sites/file") => {
            if let Err(resp) = check_admin_auth(state, req) {
                return resp;
            }
            let Ok(payload) = serde_json::from_slice::<SaveFilePayload>(&req.body) else {
                return HttpResponse::error_json(400, "Bad Request", "invalid file save JSON");
            };
            let bytes = if let Some(b64) = payload.base64 {
                match base64::engine::general_purpose::STANDARD.decode(b64.trim()) {
                    Ok(b) => b,
                    Err(e) => return HttpResponse::error_json(400, "Bad Request", e.to_string()),
                }
            } else {
                payload.content.unwrap_or_default().into_bytes()
            };
            match write_site_file_bytes(&state.data_dir, &payload.domain, &payload.path, &bytes)
                .await
            {
                Ok(saved_rel) => {
                    state.local_sites.note_site(&payload.domain, true);
                    if let Ok(path)=crate::local_sites::safe_site_file_path(&state.data_dir,&payload.domain,&saved_rel) {state.search_index.notify(path);}
                    HttpResponse::json(&serde_json::json!({ "ok": true, "path": saved_rel }))
                },
                Err(e) => HttpResponse::error_json(400, "Bad Request", e.to_string()),
            }
        }
        ("POST", "/_api/sites/delete-file") => {
            if let Err(resp) = check_admin_auth(state, req) {
                return resp;
            }
            let Ok(payload) = serde_json::from_slice::<DeleteFilePayload>(&req.body) else {
                return HttpResponse::error_json(400, "Bad Request", "invalid delete JSON");
            };
            let res = if payload.path == "*" {
                delete_entire_site(&state.data_dir, &payload.domain).await
            } else {
                delete_site_file(&state.data_dir, &payload.domain, &payload.path).await
            };
            match res {
                Ok(()) => {
                    if payload.path == "*" { state.local_sites.note_site(&payload.domain, false); }
                    if payload.path != "*" {if let Ok(path)=crate::local_sites::safe_site_file_path(&state.data_dir,&payload.domain,&payload.path) {state.search_index.notify(path);}}
                    HttpResponse::json(&serde_json::json!({ "ok": true }))
                },
                Err(e) => HttpResponse::error_json(400, "Bad Request", e.to_string()),
            }
        }
        ("POST", "/_api/wayback/scan") => {
            if let Err(resp) = check_admin_auth(state, req) { return resp; }
            let Ok(p) = serde_json::from_slice::<WaybackScanPayload>(&req.body) else {
                return HttpResponse::error_json(400, "Bad Request", "invalid scan JSON");
            };
            match scan_cdx_snapshots(state, &p.domain, &p.era, p.limit).await {
                Ok(records) => {
                    HttpResponse::json(&serde_json::json!({ "ok": true, "records": records }))
                }
                Err(e) => HttpResponse::error_json(502, "Bad Gateway", e.to_string()),
            }
        }
        ("POST", "/_api/wayback/import") => {
            if let Err(resp) = check_admin_auth(state, req) {
                return resp;
            }
            let Ok(p) = serde_json::from_slice::<WaybackImportPayload>(&req.body) else {
                return HttpResponse::error_json(400, "Bad Request", "invalid import JSON");
            };
            let clean_dom = sanitize_domain_dir(&p.domain);
            match import_domain_from_wayback(state, &clean_dom, &p.era, p.max_pages).await {
                Ok(saved) => {
                    if !saved.is_empty() { state.local_sites.note_site(&clean_dom, true); }
                    HttpResponse::json(&serde_json::json!({"ok": true, "domain": clean_dom, "saved": saved}))
                },
                Err(e) => HttpResponse::error_json(502, "Bad Gateway", e.to_string()),
            }
        }
        ("POST", "/_api/wayback/fork") => {
            if let Err(resp) = check_admin_auth(state, req) {
                return resp;
            }
            let Ok(p) = serde_json::from_slice::<ForkPayload>(&req.body) else {
                return HttpResponse::error_json(400, "Bad Request", "invalid fork JSON");
            };
            let clean_dom = sanitize_domain_dir(&p.domain);
            if classify_host(&clean_dom).is_some() {
                return HttpResponse::error_json(
                    400,
                    "Bad Request",
                    format!("{clean_dom} is a dynamic built-in startpage. Surf a Wayback domain first to fork cached snapshots!"),
                );
            }
            match fork_cached_domain_to_local(state, &clean_dom).await {
                Ok(files) => {
                    if !files.is_empty() { state.local_sites.note_site(&clean_dom, true); }
                    HttpResponse::json(&serde_json::json!({"ok": true, "domain": clean_dom, "files": files}))
                },
                Err(e) => HttpResponse::error_json(500, "Internal Error", e.to_string()),
            }
        }
        ("POST", "/_api/cache/clear") => {
            if let Err(resp) = check_admin_auth(state, req) {
                return resp;
            }
            if !state.cache_writes.flush(std::time::Duration::from_secs(3)).await { return HttpResponse::error_json(503, "Cache Busy", "Cache writes are still pending. Try again when traffic is quiet."); }
            match clear_wayback_cache(&state.data_dir).await {
                Ok(()) => HttpResponse::json(&serde_json::json!({ "ok": true })),
                Err(e) => HttpResponse::error_json(500, "Internal Error", e.to_string()),
            }
        }
        _ => HttpResponse::error_json(404, "Not Found", format!("unknown Studio endpoint: {path}")),
    }
}

/// The studio shell as this particular visitor is allowed to see it.
///
/// The lock is decided here, on the server, rather than by a script that finds
/// out afterwards: the bytes that arrive already hide the operator tabs and
/// A card is deliberately not shown at load: browsing the gateway is not an
/// operator action and must never need the password.
/// longer leave the settings open, and the page never flashes half a settings
/// screen first.  LAN position is not handled here -- proxy.rs is the boundary
/// for that and rewrites the network flag in the same body on the way out.
fn studio_shell(state: &AppState, req: &ParsedRequest) -> Vec<u8> {
    let unlocked = matches!(check_admin_auth(state, req), Ok(()));
    let locked = !state.admin_password().is_empty() && !unlocked;
    if !locked {
        return STUDIO_HTML.as_bytes().to_vec();
    }
    STUDIO_HTML
        .replace(
            r#"<html lang="en">"#,
            r#"<html lang="en" class="settings-hidden">"#,
        )
        .replace(
            r#"<button class="win-btn" id="settingsLockBtn" style="display:none" onclick="openSettingsOrUnlock()">"#,
            r#"<button class="win-btn" id="settingsLockBtn" onclick="openSettingsOrUnlock()">"#,
        )
        .replace(
            "window.__retroweb_locked = 0;",
            "window.__retroweb_locked = 1;",
        )
        .into_bytes()
}

fn check_admin_auth(state: &AppState, req: &ParsedRequest) -> Result<(), HttpResponse> {
    let current = state.admin_password();
    if current.is_empty() {
        return Ok(());
    }
    let supplied = req.header("x-admin-token").unwrap_or("");
    if supplied == current {
        Ok(())
    } else {
        Err(HttpResponse::error_json(
            401,
            "Unauthorized",
            "Admin token required (enter it in the Control Panel tab)",
        ))
    }
}

/// Strip stored secrets from a settings snapshot before it leaves the
/// server. A save that comes back with a blank password keeps the stored
/// one (see the settings and modem-routes handlers).
fn redact_settings(settings: &mut crate::config::RuntimeSettings) {
    // The admin password never travels to a browser, not even an unlocked one:
    // /_api/status already says whether one is set through auth_required.
    settings.admin_token_override = None;
    settings.ata_provision_tokens.clear();
    for route in &mut settings.modem_custom_dials {
        route.sip_trunk.password.clear();
    }
    for route in &mut settings.dial_plan.routes {
        route.sip_trunk.password.clear();
    }
    for line in &mut settings.sip_lines {
        line.password.clear();
    }
    for account in &mut settings.sip_server.accounts {
        account.password.clear();
    }
}

#[cfg(test)]
mod settings_save_button_tests {
    use super::STUDIO_HTML;

    /// One save control per settings category, and it sits at the bottom left of
    /// the box it belongs to. The node stores a single settings document, so a
    /// category either gets the standard bar or keeps the dedicated control it
    /// already had -- never both, which is how two save buttons used to appear.
    #[test]
    fn every_settings_category_has_exactly_one_bottom_save_control() {
        let lines: Vec<&str> = STUDIO_HTML.lines().collect();
        let bars: Vec<usize> = (0..lines.len())
            .filter(|i| lines[*i].trim_start().starts_with(r##"<div class="cat-save">"##))
            .collect();
        assert_eq!(bars.len(), 8, "standard bottom bars, others keep their own control");

        // each bar must be the last thing in its group box
        for i in &bars {
            let next = lines.get(i + 1).copied().unwrap_or("");
            assert_eq!(next.trim(), "</div>", "bar at line {} is not at the box bottom", i + 1);
            assert!(
                lines[*i].contains(r##"onclick="saveFromSection(this)""##),
                "bar at line {} is not wired to saveFromSection",
                i + 1
            );
        }

        // A box never gets both: the only surviving saveGlobalSettings() button is
        // the SIP box's own one, which already sits at its bottom left, and the
        // Proxy box's duplicate of it is gone.
        assert_eq!(
            STUDIO_HTML.matches(r##"onclick="saveGlobalSettings()""##).count(),
            1,
            "exactly one box may keep its own global save button"
        );
        assert!(
            STUDIO_HTML.contains(r##"onclick="saveGlobalSettings()">💾 Save SIP Settings"##),
            "the surviving global save button must be the SIP box's"
        );
        assert!(!STUDIO_HTML.contains("Save Proxy Settings"), "proxy duplicate came back");

        // the categories that own a different document keep their control
        for anchor in [
            r##"onclick="saveBot()""##,
            r##"onclick="savePhoneRoute()""##,
            r##"onclick="saveSipLine()""##,
        ] {
            assert!(STUDIO_HTML.contains(anchor), "missing own save control {anchor}");
        }

        // plus the two bars that stay on screen whatever tab is open
        assert_eq!(STUDIO_HTML.matches(r##"class="win-btn primary save-sec""##).count(), 10);
        for id in ["quickBarSave", "navToolbarSave"] {
            assert!(STUDIO_HTML.contains(&format!(r##"id="{id}""##)), "missing #{id}");
        }
        assert!(STUDIO_HTML.contains("async function saveFromSection"));
        assert!(STUDIO_HTML.contains("async function saveFeedsSettings"));
        assert!(STUDIO_HTML.contains("function paintDirty"));
    }
}
