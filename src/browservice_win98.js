// Windows 98 IE 5.0 client: global named callbacks, no callback closures.
  var presetWid = __BV_PRESET_WID__;
  var bvWinId = "";
  try {
    if (presetWid) {
      bvWinId = presetWid;
      window.name = "__bv_wid_" + bvWinId;

    } else if (typeof window.name === "string" && window.name.indexOf("__bv_wid_") === 0) {
      bvWinId = window.name.substring(9);
    } else {
      bvWinId = "w" + (new Date().getTime()) + "_" + Math.floor(Math.random() * 1000000);
      window.name = "__bv_wid_" + bvWinId;
    }
  } catch (e) {
    bvWinId = presetWid || ("w" + (new Date().getTime()) + "_" + Math.floor(Math.random() * 1000000));
  }

  // IE5's JScript 5.0/5.1 predates encodeURIComponent. escape() is
  // available there and exposes UTF-16 code units without charCodeAt, also a
  // JScript 5.5 addition. Encode query values as UTF-8, not legacy %uXXXX.
function byteHex(n) {
  var h = n.toString(16).toUpperCase();
  return "%" + (h.length < 2 ? "0" : "") + h;
}
function codeUnit(ch) {
  var e = escape(ch);
  if (e.charAt(0) !== "%") return -1;
  return parseInt(e.charAt(1) === "u" ? e.substring(2) : e.substring(1), 16);
}

  function bvEncode(value) {
    if (typeof encodeURIComponent === "function") {
      try { return encodeURIComponent(value); } catch (e) {}
    }
    var s = String(value), out = "", safe = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.!~*'()";
    for (var i = 0; i < s.length; i++) {
      var ch = s.charAt(i), cp = codeUnit(ch);
      if (cp < 0) {
        out += safe.indexOf(ch) >= 0 ? ch : (ch === "+" ? "%2B" : (ch === "/" ? "%2F" : "%40"));
        continue;
      }
      if (cp < 128 && safe.indexOf(ch) >= 0) { out += ch; continue; }
      if (cp >= 55296 && cp <= 56319) {
        var next = i + 1 < s.length ? codeUnit(s.charAt(i + 1)) : -1;
        if (next >= 56320 && next <= 57343) { cp = 65536 + (cp - 55296) * 1024 + next - 56320; i++; }
        else cp = 65533;
      } else if (cp >= 56320 && cp <= 57343) cp = 65533;
      if (cp < 128) out += byteHex(cp);
      else if (cp < 2048) out += byteHex(192 | (cp >> 6)) + byteHex(128 | (cp & 63));
      else if (cp < 65536) out += byteHex(224 | (cp >> 12)) + byteHex(128 | ((cp >> 6) & 63)) + byteHex(128 | (cp & 63));
      else out += byteHex(240 | (cp >> 18)) + byteHex(128 | ((cp >> 12) & 63)) + byteHex(128 | ((cp >> 6) & 63)) + byteHex(128 | (cp & 63));
    }
    return out;
  }
  // push/shift were also introduced in JScript 5.5. Do not modify Array's
  // prototype: the viewport's queue can use indexed writes and this helper.
  function bvShift(a) {
    if (!a.length) return null;
    var item = a[0];
    for (var i = 1; i < a.length; i++) a[i - 1] = a[i];
    a.length = a.length - 1;
    return item;
  }

  var bvFrameBase = __BV_FRAME_BASE__ + "&wid=" + bvEncode(bvWinId);
  var bvActBase = __BV_ACT_BASE__ + "&wid=" + bvEncode(bvWinId);
  var stage = document.getElementById("bvstage");
  var popBar = document.getElementById("bvpopbar");
  var downloadFrame = document.getElementById("bvdownload");
  var clipboardBox = document.getElementById("bvclipboard");
  var imgs = [document.getElementById("bva"), document.getElementById("bvb")];
  var frontIdx = 0;
  var loading = false;
  var firstFrameLoaded = false;
  var forceImmediate = true;
  var reqSeq = 0;
  var streamId = "s" + (new Date().getTime()) + "_" + Math.floor(Math.random() * 100000);
  var curW = 0, curH = 0;
  var lastX = 0, lastY = 0;
  var lastBtn = 0;
  var pressedButtons = 0;
  var navigating = false;
  var blockedPopups = [];
  var popupAttemptSeq = 0;
  var popupAttempts = {};

  function bvDims() {
    var de = document.documentElement;
    // The local stage has the iframe's dimensions, not the outer window's.
    // Older IE may report outer-window metrics; use the embedding element
    // when it is accessible, without crossing origin boundaries.
    var frame = null;
    try { if (window.parent !== window) frame = window.frameElement; } catch (e) {}
    var w = (frame && frame.clientWidth) || (stage && (stage.clientWidth || stage.offsetWidth)) || (de && de.clientWidth) || document.body.clientWidth || window.innerWidth || 1024;
    var h = (frame && frame.clientHeight) || (stage && (stage.clientHeight || stage.offsetHeight)) || (de && de.clientHeight) || document.body.clientHeight || window.innerHeight || 768;
    w = Math.max(1, Math.min(3840, w));
    h = Math.max(1, Math.min(2160, h));
    return { w: Math.round(w), h: Math.round(h) };
  }

  // Avoid iframe callbacks and dynamic function allocation on JScript 5.0.
  function openClientPopup(p) {
    if (!p || !p.url) return;
    var opened = null;
    try { opened = window.open(p.url, "_blank"); } catch (e) {}
    if (!opened) {
      blockedPopups[blockedPopups.length] = { url: p.url, name: "_blank", feat: "" };
      renderBlockedPopupBar();
    }
  }

  function renderBlockedPopupBar() {
    if (!popBar) return;
    if (blockedPopups.length === 0) {
      popBar.style.display = "none";
      return;
    }
    popBar.innerHTML = "Popup window requested (" + blockedPopups.length + ") &mdash; <u>Click to open</u>";
    popBar.style.display = "block";
  }

  function bvPopMouse(ev) {
    ev = ev || window.event;
    if (ev.stopPropagation) ev.stopPropagation();
    ev.cancelBubble = true;
  }
  function bvPopClick(ev) {
    ev = ev || window.event;
    if (ev.stopPropagation) ev.stopPropagation();
    ev.cancelBubble = true;
    while (blockedPopups.length > 0) {
      var item = bvShift(blockedPopups);
      try { window.open(item.url, "_blank"); } catch (e) {}
    }
    renderBlockedPopupBar();
    return false;
  }
  if (popBar) {
    popBar.onmousedown = bvPopMouse;
    popBar.onmouseup = bvPopMouse;
    popBar.onclick = bvPopClick;
  }

  function triggerClientDownload(dl) {
    if (!dl || !dl.url || !downloadFrame) return;
    try { downloadFrame.src = dl.url; } catch (e) {}
  }

  // IE5.0 on some Windows 98 systems exposes clipboardData.setData but
  // silently leaves the clipboard unchanged. Use a selected textarea and the
  // native copy command, synchronously from the user's keyboard event.
  function writeClientClipboard(text) {
    if (!clipboardBox || !document.execCommand) return false;
    var copied = false;
    try {
      clipboardBox.value = text || "";
      clipboardBox.focus();
      clipboardBox.select();
      copied = document.execCommand("Copy") === true;
    } catch (e) { copied = false; }
    try { if (stage && stage.focus) stage.focus(); } catch (focusErr) {}
    return copied;
  }

  function readClientClipboard() {
    try {
      if (window.clipboardData && window.clipboardData.getData) return window.clipboardData.getData("Text") || "";
    } catch (clipErr) {}
    if (!clipboardBox) return "";
    try {
      clipboardBox.value = "";
      clipboardBox.focus();
      if (document.execCommand) document.execCommand("paste");
      var v = clipboardBox.value || "";
      if (stage && stage.focus) stage.focus();
      return v;
    } catch (e) {
      try { if (stage && stage.focus) stage.focus(); } catch (e2) {}
      return "";
    }
  }

  // Assign frame event handlers only once. Replacing DOM handlers on every
  // frame can trigger a JScript.DLL crash on some IE5/Windows 98 installations.
  // Exactly one image request is in flight; frontIdx identifies its peer.
  function bvFrameLoaded(idx) {
    if (!loading || idx === frontIdx) return;
    var back = imgs[idx], front = imgs[frontIdx];
    loading = false;
    firstFrameLoaded = true;
    back.style.visibility = "visible";
    back.style.zIndex = 2;
    front.style.zIndex = 1;
    frontIdx = idx;
    pumpFrames();
  }
  function bvFrameFailed(idx) {
    if (!loading || idx === frontIdx) return;
    loading = false;
    setTimeout(pumpFrames, 16);
  }
  function bvFrameALoaded() { bvFrameLoaded(0); }
  function bvFrameBLoaded() { bvFrameLoaded(1); }
  function bvFrameAFailed() { bvFrameFailed(0); }
  function bvFrameBFailed() { bvFrameFailed(1); }
  imgs[0].onload = bvFrameALoaded;
  imgs[1].onload = bvFrameBLoaded;
  imgs[0].onerror = bvFrameAFailed;
  imgs[1].onerror = bvFrameBFailed;

  function pumpFrames() {
    if (loading || navigating) return;
    var d = bvDims();
    var resized = (d.w !== curW || d.h !== curH);
    curW = d.w;
    curH = d.h;
    var pollFlag = (!firstFrameLoaded || forceImmediate || resized) ? "0" : "1";
    forceImmediate = false;

    var back = imgs[1 - frontIdx];
    loading = true;
    reqSeq++;
    back.src = bvFrameBase + "&w=" + curW + "&h=" + curH + "&poll=" + pollFlag + "&s=" + streamId + "&r=" + reqSeq;
  }

  function makeXhr() {
    if (window.XMLHttpRequest) return new XMLHttpRequest();
    if (window.ActiveXObject) {
      try { return new ActiveXObject("Msxml2.XMLHTTP"); } catch (e) {
        try { return new ActiveXObject("Microsoft.XMLHTTP"); } catch (e2) {}
      }
    }
    return null;
  }

  var actQueue = [];
  var actInFlight = false;
  // This Windows 98 client always keeps clipboard commands in the key event,
  // including when a newer JScript engine has been installed.
  var bvLegacyClipboard = true;

  function enqueueAct(qs, coalesceKind) {
    if (navigating) return;
    if (coalesceKind) {
      for (var i = actQueue.length - 1; i >= 0; i--) {
        if (actQueue[i].kind === coalesceKind) {
          actQueue[i].qs = qs;
          drainActQueue();
          return;
        }
        break;
      }
    }
    actQueue[actQueue.length] = { qs: qs, kind: coalesceKind || "" };
    drainActQueue();
  }

  function applyActionResponse(o, allowClipboard) {
    if (o && o.title && o.title !== document.title) document.title = o.title;
    if (o && o.popups && o.popups.length) {
      for (var pi = 0; pi < o.popups.length; pi++) openClientPopup(o.popups[pi]);
    }
    if (o && o.downloads && o.downloads.length) {
      for (var di = 0; di < o.downloads.length; di++) triggerClientDownload(o.downloads[di]);
    }
    if (allowClipboard && o && typeof o.clip === "string") writeClientClipboard(o.clip);
    if (o && o.nav && !navigating) { navigating = true; window.location.href = o.nav; }
  }

  function parseActionResponse(x) {
    if (x.status !== 200 || !x.responseText) throw new Error("Action request failed");
    return window.JSON ? JSON.parse(x.responseText) : eval("(" + x.responseText + ")");
  }

  var bvActionXhr = null;
  function bvActionReady() {
    var x = bvActionXhr;
    if (!x || x.readyState !== 4) return;
    bvActionXhr = null;
    actInFlight = false;
    try { applyActionResponse(parseActionResponse(x), false); } catch (e) {}
    drainActQueue();
  }
  function drainActQueue() {
    if (actInFlight || navigating || actQueue.length === 0) return;
    var item = bvShift(actQueue);
    var x = makeXhr();
    if (!x) return;
    actInFlight = true;
    bvActionXhr = x;
    var d = bvDims();
    try {
      x.open("GET", bvActBase + "&w=" + d.w + "&h=" + d.h + item.qs + "&_t=" + (++reqSeq), true);
      x.onreadystatechange = bvActionReady;
      x.send(null);
    } catch (e) { bvActionXhr = null; actInFlight = false; }
  }

  // Synchronous only on the old JScript path. Waiting here can block IE until
  // the server/network responds, but the copy command must run inside the key event.
  // Do not overtake pending mouseup/selection actions; ask for a retry instead.
  function legacyClipboardShortcut(cut) {
    if (actInFlight || actQueue.length || navigating) {
      alert("The page is still processing input. Please wait a moment and try copying again.");
      return;
    }
    if (!clipboardBox || !document.execCommand) {
      alert("Clipboard access is unavailable in this browser.");
      return;
    }
    actInFlight = true;
    var copied = false;
    try {
      var d = bvDims();
      var x = makeXhr();
      if (!x) throw new Error("XMLHTTP is unavailable");
      x.open("GET", bvActBase + "&w=" + d.w + "&h=" + d.h + "&op=copy&_t=" + (++reqSeq), false);
      x.send(null);
      var o = parseActionResponse(x);
      if (!o || o.ok !== true) throw new Error("Copy request failed");
      if (typeof o.clip !== "string" || !o.clip) {
        applyActionResponse(o, false);
        alert("No selected text was returned. Select text and try again.");
        return;
      }
      if (!writeClientClipboard(o.clip)) throw new Error("Clipboard copy command failed");
      copied = true;
      applyActionResponse(o, false);
      // Retrieve and copy first; do not cut if the copy command reports failure.
      if (cut && !navigating) {
        var c = makeXhr();
        if (!c) throw new Error("XMLHTTP is unavailable");
        c.open("GET", bvActBase + "&w=" + d.w + "&h=" + d.h + "&op=cut&_t=" + (++reqSeq), false);
        c.send(null);
        var cutResult = parseActionResponse(c);
        if (!cutResult || cutResult.ok !== true) throw new Error("Cut request failed");
        applyActionResponse(cutResult, false);
      }
    } catch (e) {
      alert(copied ? "Text was copied, but cutting it may not have completed." : "Could not copy text. Please try again.");
    } finally {
      actInFlight = false;
      drainActQueue();
    }
  }

  function modMask(ev) {
    return (ev.altKey ? 1 : 0) | (ev.ctrlKey ? 2 : 0) | (ev.metaKey ? 4 : 0) | (ev.shiftKey ? 8 : 0);
  }

  function buttonBit(b) {
    return (b === 2) ? 2 : ((b === 1) ? 4 : 1);
  }

  function normMouseButton(ev, isUp) {
    if (typeof ev.which === "number" && ev.which > 0) {
      var wb = (ev.which === 2) ? 1 : ((ev.which === 3) ? 2 : 0);
      if (!isUp) lastBtn = wb;
      return wb;
    }
    if (typeof ev.button === "number") {
      if (window.addEventListener) {
        if (!isUp) lastBtn = ev.button;
        return ev.button;
      }
      if (isUp && ev.button === 0) return lastBtn;
      var ib = (ev.button & 1) ? 0 : ((ev.button & 2) ? 2 : ((ev.button & 4) ? 1 : 0));
      if (!isUp) lastBtn = ib;
      return ib;
    }
    return isUp ? lastBtn : 0;
  }

  function evCoords(ev) {
    var cx = (typeof ev.clientX === "number") ? ev.clientX : lastX;
    var cy = (typeof ev.clientY === "number") ? ev.clientY : lastY;
    var front = imgs[frontIdx];
    if (front && front.getBoundingClientRect) {
      var r = front.getBoundingClientRect();
      var rw = r.right - r.left;
      var rh = r.bottom - r.top;
      cx = cx - r.left;
      cy = cy - r.top;
      var nw = front.naturalWidth || curW;
      var nh = front.naturalHeight || curH;
      if (rw > 0 && nw > 0) cx = cx * nw / rw;
      if (rh > 0 && nh > 0) cy = cy * nh / rh;
    }
    lastX = Math.round(cx);
    lastY = Math.round(cy);
    return "&x=" + lastX + "&y=" + lastY;
  }

  // Like Browservice's legacy client, listen on the document so IE6 keeps
  // delivering the drag sequence even when the alternating frame image changes.
  function bvMouseDown(ev) {
    ev = ev || window.event;
    if (stage.focus) stage.focus();
    var b = normMouseButton(ev, false);
    pressedButtons |= buttonBit(b);
    var btns = pressedButtons;
    enqueueAct("&op=mousedown" + evCoords(ev) + "&b=" + b + "&btns=" + btns + "&cc=" + (ev.detail || 1) + "&m=" + modMask(ev), "");
    if (ev.preventDefault) ev.preventDefault();
    ev.returnValue = false;
    return false;
  };

  function bvMouseUp(ev) {
    ev = ev || window.event;
    var b = normMouseButton(ev, true);
    pressedButtons &= ~buttonBit(b);
    enqueueAct("&op=mouseup" + evCoords(ev) + "&b=" + b + "&btns=0&cc=" + (ev.detail || 1) + "&m=" + modMask(ev), "");
    if (ev.preventDefault) ev.preventDefault();
    ev.returnValue = false;
    return false;
  };

  function bvContextMenu(ev) {
    ev = ev || window.event;
    if (ev && ev.preventDefault) ev.preventDefault();
    ev.returnValue = false;
    return false;
  };
  // Match Browservice's legacy document-wide drag cancellation for IE6.
  function bvDragStart() { return false; }

  function bvFlushMove() {
    moveTimer = null;
    if (latestMoveEv) {
      var q = latestMoveEv;
      latestMoveEv = null;
      enqueueAct(q, "move");
    }
  }
  var moveTimer = null;
  var latestMoveEv = null;
  function bvMouseMove(ev) {
    ev = ev || window.event;
    // IE6 lacks MouseEvent.buttons; retain the pressed mask from down/up events so
    // the remote browser continues a drag selection while the pointer moves.
    var btns = (typeof ev.buttons === "number") ? ev.buttons : pressedButtons;
    latestMoveEv = "&op=move" + evCoords(ev) + "&btns=" + btns + "&m=" + modMask(ev);
    if (!moveTimer) {
      moveTimer = setTimeout(bvFlushMove, 32);
    }
  };

  function bvFlushWheel() {
    wheelTimer = null;
    var sx = Math.round(wheelDX), sy = Math.round(wheelDY);
    wheelDX = 0; wheelDY = 0;
    if (sx !== 0 || sy !== 0) {
      enqueueAct("&op=wheel&x=" + lastX + "&y=" + lastY + "&dx=" + sx + "&dy=" + sy + "&m=" + wheelMods, "wheel");
    }
  }
  var wheelDX = 0, wheelDY = 0, wheelMods = 0, wheelTimer = null;
  function handleWheel(ev) {
    ev = ev || window.event;
    var dx = 0, dy = 0;
    if (typeof ev.deltaY === "number") {
      dx = ev.deltaX || 0;
      dy = ev.deltaY || 0;
      if (ev.deltaMode === 1) { dx *= 40; dy *= 40; }
      else if (ev.deltaMode === 2) { dx *= 600; dy *= 600; }
    } else if (typeof ev.wheelDelta === "number") {
      dy = -ev.wheelDelta;
    } else if (typeof ev.detail === "number") {
      dy = ev.detail * 40;
    }
    evCoords(ev);
    wheelDX += dx;
    wheelDY += dy;
    wheelMods = modMask(ev);
    if (!wheelTimer) {
      wheelTimer = setTimeout(bvFlushWheel, 16);
    }
    if (ev.preventDefault) ev.preventDefault();
    ev.returnValue = false;
    return false;
  }

  if (window.addEventListener) {
    window.addEventListener("wheel", handleWheel, { passive: false });
    window.addEventListener("DOMMouseScroll", handleWheel, false);
  }
  window.onmousewheel = document.onmousewheel = handleWheel;

  function shouldLetBrowserHandle(ev, k) {
    if (k === "F5" || k === "F11" || k === "F12") return true;
    if ((ev.ctrlKey || ev.metaKey) && (k === "r" || k === "R" || k === "l" || k === "L" || k === "t" || k === "T" || k === "w" || k === "W" || k === "n" || k === "N")) return true;
    if (ev.altKey && (k === "ArrowLeft" || k === "ArrowRight" || k === "Left" || k === "Right")) return true;
    return false;
  }

  function keyNameFromEvent(ev) {
    if (ev.key && ev.key !== "Unidentified") return ev.key;
    var kc = ev.keyCode || ev.which || 0;
    switch (kc) {
      case 8: return "Backspace";
      case 9: return "Tab";
      case 13: return "Enter";
      case 27: return "Escape";
      case 32: return " ";
      case 33: return "PageUp";
      case 34: return "PageDown";
      case 35: return "End";
      case 36: return "Home";
      case 37: return "ArrowLeft";
      case 38: return "ArrowUp";
      case 39: return "ArrowRight";
      case 40: return "ArrowDown";
      case 45: return "Insert";
      case 46: return "Delete";
      default:
        if (kc >= 48 && kc <= 90) {
          var ch = String.fromCharCode(kc);
          return ev.shiftKey ? ch.toUpperCase() : ch.toLowerCase();
        }
        return "";
    }
  }

  function isClipboardShortcut(ev, k) {
    var ctrl = !!(ev.ctrlKey || ev.metaKey);
    return (ctrl && (k === "c" || k === "C" || k === "x" || k === "X" || k === "v" || k === "V" || k === "Insert" || k === "Ins")) ||
      (ev.shiftKey && (k === "Insert" || k === "Ins"));
  }

  function clipboardShortcut(ev, k) {
    var ctrl = !!(ev.ctrlKey || ev.metaKey);
    if (ctrl && (k === "c" || k === "C")) {
      if (bvLegacyClipboard) legacyClipboardShortcut(false); else enqueueAct("&op=copy", "");
      return true;
    }
    if (ctrl && (k === "x" || k === "X")) {
      if (bvLegacyClipboard) legacyClipboardShortcut(true); else enqueueAct("&op=cut", "");
      return true;
    }
    if ((ctrl && (k === "v" || k === "V")) || (ev.shiftKey && (k === "Insert" || k === "Ins"))) {
      var pasted = readClientClipboard();
      if (pasted) enqueueAct("&op=text&t=" + bvEncode(pasted), "");
      return true;
    }
    if (ctrl && (k === "Insert" || k === "Ins")) {
      if (bvLegacyClipboard) legacyClipboardShortcut(false); else enqueueAct("&op=copy", "");
      return true;
    }
    return false;
  }

  function isPrintableKey(k) { return !!k && k.length === 1; }
  function preventHandled(ev) {
    if (ev.preventDefault) ev.preventDefault();
    ev.returnValue = false;
    return false;
  }

  function bvKeyDown(ev) {
    ev = ev || window.event;
    var k = keyNameFromEvent(ev);
    if (!k || k === "Shift" || k === "Control" || k === "Alt" || k === "Meta") return true;
    if (clipboardShortcut(ev, k)) return preventHandled(ev);
    if (shouldLetBrowserHandle(ev, k)) return true;
    var altGr = !!(ev.ctrlKey && ev.altKey && !ev.metaKey);
    if (altGr && isPrintableKey(k)) return true;
    if (isPrintableKey(k) && !ev.ctrlKey && !ev.metaKey && !ev.altKey) return true;
    var vk = ev.keyCode || ev.which || 0;
    enqueueAct("&op=keydown&k=" + bvEncode(k) + "&vk=" + vk + "&m=" + modMask(ev), "");
    return preventHandled(ev);
  };

  function bvKeyUp(ev) {
    ev = ev || window.event;
    var k = keyNameFromEvent(ev);
    if (!k || k === "Shift" || k === "Control" || k === "Alt" || k === "Meta") return true;
    if (isClipboardShortcut(ev, k) || shouldLetBrowserHandle(ev, k)) return true;
    var altGr = !!(ev.ctrlKey && ev.altKey && !ev.metaKey);
    if (altGr && isPrintableKey(k)) return true;
    if (isPrintableKey(k) && !ev.ctrlKey && !ev.metaKey && !ev.altKey) return true;
    var vk = ev.keyCode || ev.which || 0;
    enqueueAct("&op=keyup&k=" + bvEncode(k) + "&vk=" + vk + "&m=" + modMask(ev), "");
    return preventHandled(ev);
  };

  function bvKeyPress(ev) {
    ev = ev || window.event;
    if (ev.ctrlKey && !ev.altKey || ev.metaKey || (ev.altKey && !ev.ctrlKey)) return true;
    var code = ev.charCode || ev.which || ev.keyCode || 0;
    if (code < 32 || code === 127) return true;
    var ch = String.fromCharCode(code);
    enqueueAct("&op=char&c=" + bvEncode(ch) + "&m=" + modMask(ev), "");
    return preventHandled(ev);
  };

  function bvPaste(ev) {
    var pasted = readClientClipboard();
    if (pasted) enqueueAct("&op=text&t=" + bvEncode(pasted), "");
    return preventHandled(ev || window.event);
  };

  function bvFinishResize() {
    forceImmediate = true;
    enqueueAct("&op=poll", "poll");
    if (!loading) pumpFrames();
  }
  var resizeTimer = null;
  function bvResize() {
    if (resizeTimer) clearTimeout(resizeTimer);
    resizeTimer = setTimeout(bvFinishResize, 80);
  };

  function bvPoll() {
    if (!navigating && actQueue.length === 0 && !actInFlight) enqueueAct("&op=poll", "poll");
  }
  document.onmousedown = bvMouseDown;
  document.onmouseup = bvMouseUp;
  stage.oncontextmenu = bvContextMenu;
  document.ondragstart = bvDragStart;
  document.onmousemove = bvMouseMove;
  document.onkeydown = bvKeyDown;
  document.onkeyup = bvKeyUp;
  document.onkeypress = bvKeyPress;
  document.onpaste = bvPaste;
  window.onresize = bvResize;
  setInterval(bvPoll, 800);

  if (stage && stage.focus) stage.focus();
  pumpFrames();
