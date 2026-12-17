  // Routed PPP: one bounded rectangle or one full image per update. A full
  // image becomes the base layer; a later rectangle replaces the prior region.
  // Win3.11 uses fewer idle timers and a longer gap between displayed images.
  var bvPppWin311 = __BV_PPP_WIN311__;
  var bvPppActive = false, bvPppFallback = false, bvPppNeedBase = false;
  var bvPppToken = 0, bvPppAwaiting = false, bvPppRequestedAt = 0;
  var bvPppAck = 0, bvPppBatch = 0, bvPppItems = [];
  var bvPppBaseOverlay = null, bvPppRegion = null;
  var bvPppInflight = 0, bvPppNextPoll = 0, bvPppLastPaint = 0;
  var bvPppTimer = null, bvPppTimerDue = 0;
  var bvPppAbort = 0, bvPppMask = 0, bvPppInputSerial = 0, bvPppRequestSerial = 0;
  // Keep the manifest separate from the input FIFO. Navigating a hidden
  // frame on every poll plays the Windows Start Navigation sound in IE.
  var bvPppXhr = null;
  function bvPppCancelRequest() {
    var x = bvPppXhr;
    bvPppXhr = null;
    if (x) { try { x.abort(); } catch (e) {} }
  }
  function bvPppReady() {
    var x = bvPppXhr;
    if (!x || x.readyState !== 4) return;
    bvPppXhr = null;
    try {
      var reply = parseActionResponse(x);
      if (reply && reply[0] === bvPppToken) {
        bvPppManifest(reply[0], reply[1], reply[2]);
        return;
      }
    } catch (e) {}
    bvPppAwaiting = false;
    bvPppNextPoll = bvPppNow() + 1500;
    bvPppSchedule(1500);
  }
  function bvPppNow() { return new Date().getTime(); }
  function bvPppSchedule(delay) {
    if (navigating) return;
    if (typeof delay !== "number" || delay < 0) delay = 0;
    var due = bvPppNow() + delay;
    if (bvPppTimer !== null && bvPppTimerDue <= due) return;
    if (bvPppTimer !== null) clearTimeout(bvPppTimer);
    bvPppTimerDue = due; bvPppTimer = setTimeout("bvPppTick()", delay);
  }
  function bvPppDiscard(node) {
    if (!node) return;
    try { node.onload = null; node.onerror = null; node.src = "about:blank"; } catch (e) {}
    try { if (node.parentNode) node.parentNode.removeChild(node); } catch (e2) {}
  }
  function bvPppInterrupt(qs) {
    if (qs.indexOf("&op=move") === 0 || qs.indexOf("&op=poll") === 0) return;
    bvPppInputSerial++;
    var mask = 0;
    for (var i = 0; i < bvPppItems.length; i++) {
      var item = bvPppItems[i];
      if (item.state === 2) mask |= (1 << item.index);
      if (item.state === 1) { bvPppDiscard(item.node); item.node = null; bvPppInflight--; }
    }
    if (bvPppItems.length && bvPppBatch) {
      bvPppAbort = bvPppBatch; bvPppMask = mask; bvPppItems = []; bvPppBatch = 0;
    }
    // Let an input wake the client promptly without forcing continuous paints.
    bvPppNextPoll = Math.max(bvPppNow(), bvPppLastPaint + (bvPppWin311 ? 350 : 0));
    bvPppSchedule(0);
  }
  function bvPppClear() {
    bvPppCancelRequest();
    bvPppInterrupt("&op=reset");
    if (bvPppBaseOverlay) bvPppDiscard(bvPppBaseOverlay);
    if (bvPppRegion) bvPppDiscard(bvPppRegion.node);
    bvPppBaseOverlay = null; bvPppRegion = null; bvPppItems = []; bvPppInflight = 0; bvPppAck = 0;
    bvPppBatch = 0; bvPppAbort = 0; bvPppMask = 0; bvPppAwaiting = false; bvPppToken++; bvPppActive = false;
  }
  function bvPppReset() {
    bvPppClear(); bvPppNeedBase = true; forceImmediate = true; bvPppSchedule(0);
  }
  function bvPppBegin() {
    var dims = bvDims();
    if (dims.w !== curW || dims.h !== curH) { bvPppReset(); return; }
    bvPppNeedBase = false; bvPppLastPaint = bvPppNow();
    if (bvPppFallback) bvPppNextPoll = bvPppNow() + (bvPppWin311 ? 3500 : 1500);
    else { bvPppActive = true; bvPppNextPoll = 0; }
    bvPppSchedule(0);
  }
  function bvPppTileLoaded() {
    var el = this;
    if ((!el || !el.bvItem) && window.event) el = window.event.srcElement;
    var i = el && el.bvItem;
    if (!i || i.state !== 1 || i.node !== el) return;
    i.state = 2; bvPppInflight--;
    if (i.full) {
      if (bvPppRegion) bvPppDiscard(bvPppRegion.node);
      if (bvPppBaseOverlay) bvPppDiscard(bvPppBaseOverlay);
      bvPppRegion = null; bvPppBaseOverlay = el;
    } else {
      if (bvPppRegion) bvPppDiscard(bvPppRegion.node);
      bvPppRegion = {node:el,x:i.x,y:i.y,w:i.w,h:i.h};
    }
    el.style.visibility = "visible";
    bvPppLastPaint = bvPppNow();
    // Win16 IE may miss clicks while refreshing. Its input window must
    // start after the image paints, regardless of how long it took to load.
    bvPppNextPoll = bvPppWin311 ? bvPppLastPaint + 1400 :
      Math.max(i.started + 350, bvPppLastPaint + 100);
    bvPppSchedule(0);
  }
  function bvPppFailItem(i) {
    if (!i || i.state !== 1 || !i.node) return;
    var el = i.node; i.state = 0; i.node = null; bvPppInflight--; bvPppDiscard(el); i.fails++;
    if (i.fails >= 3) { bvPppFallback = true; bvPppReset(); return; }
    bvPppNextPoll = bvPppNow() + 1000; bvPppSchedule(1000);
  }
  function bvPppTileFailed() {
    var el = this;
    if ((!el || !el.bvItem) && window.event) el = window.event.srcElement;
    bvPppFailItem(el && el.bvItem);
  }
  function bvPppManifest(token, batch, records) {
    if (!bvPppAwaiting || token !== bvPppToken || !bvPppActive) return;
    bvPppAwaiting = false; bvPppAbort = 0; bvPppMask = 0;
    if (records === null || records.length > 1) { bvPppFallback = true; bvPppReset(); return; }
    // Recheck stale empty replies promptly on XMLHTTP clients only.
    if (bvPppRequestSerial !== bvPppInputSerial && (batch || !bvPppWin311)) {
      bvPppAbort = batch; bvPppNextPoll = 0; bvPppSchedule(0); return;
    }
    bvPppItems = []; bvPppInflight = 0; bvPppBatch = batch;
    if (records.length) {
      var r = records[0];
      bvPppItems[0] = {index:r[0],x:r[1],y:r[2],w:r[3],h:r[4],full:r[5] === 1,state:0,node:null,fails:0,started:0};
      bvPppSchedule(0);
    } else {
      bvPppNextPoll = bvPppNow() + (bvPppWin311 ? 3500 : 1500);
      bvPppSchedule(bvPppNextPoll - bvPppNow());
    }
  }
  function bvPppStartTile(i) {
    try {
      var el = document.createElement("img");
      el.bvItem = i; el.onload = bvPppTileLoaded; el.onerror = bvPppTileFailed;
      el.style.position = "absolute"; el.style.left = i.x + "px"; el.style.top = i.y + "px";
      el.style.width = i.w + "px"; el.style.height = i.h + "px"; el.style.border = "0";
      el.style.zIndex = i.full ? 3 : (bvPppBaseOverlay ? 4 : 3); el.style.visibility = "hidden";
      i.node = el; i.state = 1; i.started = bvPppNow(); bvPppInflight++; stage.appendChild(el);
      el.src = bvFrameBase.replace("/frame.jpg?", "/patch.jpg?") + "&s=" + streamId + "&batch=" + bvPppBatch + "&i=" + i.index + "&_t=" + (++reqSeq);
    } catch (e) { bvPppFallback = true; bvPppReset(); }
  }
  function bvPppTick() {
    bvPppTimer = null; bvPppTimerDue = 0;
    if (navigating) return;
    var now = bvPppNow();
    if (actInFlight || actQueue.length) { bvPppSchedule(bvPppWin311 ? 500 : 250); return; }
    if (bvPppNeedBase) {
      if (!loading) pumpFrames();
      bvPppSchedule(1000); return;
    }
    if (bvPppFallback) {
      if (!loading && now >= bvPppNextPoll) pumpFrames();
      bvPppSchedule(1000); return;
    }
    if (!bvPppActive) return;
    if (bvPppAwaiting) {
      if (now - bvPppRequestedAt < 20000) { bvPppSchedule(20000 - (now - bvPppRequestedAt)); return; }
      bvPppCancelRequest();
      bvPppAwaiting = false;
    }
    if (bvPppInflight && bvPppItems.length) {
      var item = bvPppItems[0];
      if (now - item.started < 180000) { bvPppSchedule(180000 - (now - item.started)); return; }
      bvPppFailItem(item); return;
    }
    if (now < bvPppNextPoll) { bvPppSchedule(bvPppNextPoll - now); return; }
    if (bvPppItems.length) {
      if (bvPppItems[0].state === 0) { bvPppStartTile(bvPppItems[0]); bvPppSchedule(180000); return; }
      if (bvPppItems[0].state === 2) { bvPppAck = bvPppBatch; bvPppItems = []; }
    }
    if (!bvPppItems.length && !bvPppInflight) {
      var cover = "";
      if (bvPppRegion) cover = "&cx=" + bvPppRegion.x + "&cy=" + bvPppRegion.y + "&cw=" + bvPppRegion.w + "&ch=" + bvPppRegion.h;
      bvPppToken++; bvPppAwaiting = true; bvPppRequestedAt = now; bvPppRequestSerial = bvPppInputSerial;
      var url = bvFrameBase.replace("/frame.jpg?", "/patch-list?") + "&s=" + streamId + "&ack=" + bvPppAck + "&abort=" + bvPppAbort + "&mask=" + bvPppMask + cover + "&token=" + bvPppToken + "&_t=" + (++reqSeq);
      try {
        if (bvPppWin311) {
          bvElement("bvpatch").src = url;
        } else {
          bvPppXhr = makeXhr();
          bvPppXhr.open("GET", url + "&json=1", true);
          bvPppXhr.onreadystatechange = bvPppReady;
          bvPppXhr.send(null);
        }
      } catch (e) { bvPppFallback = true; bvPppReset(); return; }
      bvPppSchedule(20000);
    }
  }
