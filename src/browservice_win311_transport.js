  // Win16 IE may have no XMLHTTP ActiveX control. A hidden same-origin frame
  // carries one action at a time; the server replies with a parent callback.
  // The sequence token rejects late replies, and a timeout never replays an
  // input that might already have reached the server.
  var bvWin311FrameToken = 0;
  var bvWin311FrameTimer = null;
  function bvWin311ActionTimeout() {
    bvWin311FrameTimer = null;
    if (actInFlight) alert("The viewport could not finish sending input. Please reload the page.");
  }
  function bvWin311ActionDone(token, response) {
    if (!actInFlight || token !== bvWin311FrameToken) return;
    if (bvWin311FrameTimer !== null) clearTimeout(bvWin311FrameTimer);
    bvWin311FrameTimer = null;
    actInFlight = false;
    try { applyActionResponse(response, false); } catch (e) {}
    // Do not navigate the frame while its response script is still executing.
    setTimeout("drainActQueue()", 0);
  }
  function drainActQueue() {
    if (actInFlight || navigating || actQueue.length === 0) return;
    var frame = bvElement("bvaction");
    if (!frame) { alert("The viewport input frame is unavailable. Please reload the page."); return; }
    var item = bvShift(actQueue);
    var d = bvDims();
    bvWin311FrameToken = ++reqSeq;
    actInFlight = true;
    try {
      frame.src = bvActBase + "&w=" + d.w + "&h=" + d.h + item.qs + "&afseq=" + bvWin311FrameToken;
      bvWin311FrameTimer = setTimeout("bvWin311ActionTimeout()", 20000);
    } catch (e) {
      actInFlight = false;
      alert("The viewport could not send input. Please reload the page.");
    }
  }
