// turnstilePatch/script.js —— 修复 CDP Input 域的 screenX/screenY 泄漏
// crbug 40280325 / 1477537：Input.dispatchMouseEvent 派发的 MouseEvent，
// 其 screenX/screenY 被设成与 x/y 完全相同。Turnstile 用
//   is_bot = (e.pageX == e.screenX && e.pageY == e.screenY)
// 判定自动化。真实浏览器里 screenX = clientX + 窗口在屏上的位置 + 浏览器左边框，
// screenY = clientY + 窗口 y + 标题栏/工具栏高度。
// 这里不编随机常量（会造成 screenX 超出 screen.width 的自相矛盾），
// 而是按真实几何关系换算，并给反爬脚本留下可自洽校验的数值。
(() => {
  if (window.__screenPatchInstalled) return;
  try {
    Object.defineProperty(window, '__screenPatchInstalled', { value: true, enumerable: false });
  } catch (e) { return; }

  // 浏览器 chrome（边框 + 工具栏）在窗口里占掉的像素
  const frameOffsetX = () =>
    Math.round(window.screenX || window.screenLeft || 0) +
    Math.max(0, Math.round((window.outerWidth - window.innerWidth) / 2));
  const frameOffsetY = () =>
    Math.round(window.screenY || window.screenTop || 0) +
    Math.max(0, Math.round(window.outerHeight - window.innerHeight));

  const patch = (name, calc) => {
    try {
      // 保留原 descriptor 的 configurable/enumerable 语义，只换访问器
      const d = Object.getOwnPropertyDescriptor(MouseEvent.prototype, name);
      Object.defineProperty(MouseEvent.prototype, name, {
        get: calc,
        configurable: d ? d.configurable !== false : true,
        enumerable: d ? !!d.enumerable : true
      });
    } catch (e) { /* 被冻结就放弃，别抛错污染页面 */ }
  };

  patch('screenX', function () { return Math.round(this.clientX + frameOffsetX()); });
  patch('screenY', function () { return Math.round(this.clientY + frameOffsetY()); });

  // ---- 诊断：记录本 frame 真正收到的鼠标事件（用于从 CDP 侧读回取证）----
  const diag = { patched: true, href: location.href, events: [] };
  try { Object.defineProperty(window, '__spDiag', { value: diag, enumerable: false }); } catch (e) {}
  const record = (e) => {
    if (diag.events.length >= 8) return;
    diag.events.push({
      t: e.type,
      client: [Math.round(e.clientX), Math.round(e.clientY)],
      page: [Math.round(e.pageX), Math.round(e.pageY)],
      screen: [Math.round(e.screenX), Math.round(e.screenY)],
      off: [frameOffsetX(), frameOffsetY()],
      vp: [Math.round(window.screenX || 0), Math.round(window.screenY || 0)],
      win: [Math.round(window.outerWidth), Math.round(window.outerHeight), Math.round(window.innerWidth), Math.round(window.innerHeight)],
      focused: document.hasFocus(),
      vis: document.visibilityState,
      trusted: e.isTrusted,
      ts: Math.round(e.timeStamp)
    });
  };
  ['mousemove', 'mousedown', 'mouseup', 'pointerdown', 'pointerup'].forEach((t) =>
    document.addEventListener(t, record, true)
  );
})();
