#!/usr/bin/env python3
"""Exercise the actual embedded Windows watchdog under Wine, without WebView2.

Requires mcs, Wine with Wine Mono installed, and a usable Wine prefix.
This tests Windows-API behavior in Wine, NOT real Windows, WebView2 startup,
or the Rust APE's Windows process identity and launch integration.
"""
import os
from pathlib import Path
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
source = (root / 'src/browservice.rs').read_text().split('const WV2_HOST_CS: &str = r#"', 1)[1].split('"#;', 1)[0]
with tempfile.TemporaryDirectory(prefix='retroweb-watchdog-') as temp:
    temp = Path(temp)
    (temp / 'host.cs').write_text(source)
    subprocess.run(['mcs', '-target:winexe', '-platform:x64', '-r:System.dll', '-r:System.Drawing.dll', '-r:System.Windows.Forms.dll', '-out:' + str(temp / 'host.exe'), str(temp / 'host.cs')], check=True)
    subprocess.run(['mcs', '-target:exe', '-platform:x64', '-out:' + str(temp / 'test.exe'), str(root / 'tests/webview_parent_windows.cs')], check=True)
    env = dict(os.environ, WINEDEBUG='-all')
    wine = env.get('WINE64', '/usr/lib/wine/wine64')
    subprocess.run([wine, 'test.exe'], cwd=temp, env=env, check=True, timeout=60)
