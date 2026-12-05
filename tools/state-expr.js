(() => {
  const el = document.querySelector('.cf-turnstile, #turnstile-container');
  if (!el) return 'none';
  const r = el.getBoundingClientRect();
  const nested = [];
  (function walk(root, d) {
    let nodes = [];
    try { nodes = root.querySelectorAll('*'); } catch (e) { return; }
    nodes.forEach((node) => {
      if (node.tagName === 'IFRAME') {
        const rr = node.getBoundingClientRect();
        nested.push('d' + d + '@' + Math.round(rr.x) + ',' + Math.round(rr.y) + ',' + Math.round(rr.width) + 'x' + Math.round(rr.height) + '|' + (node.src || '').slice(0, 36));
      }
      if (node.shadowRoot) walk(node.shadowRoot, d + 1);
      if (node.tagName === 'IFRAME') { try { if (node.contentDocument) walk(node.contentDocument, d + 1); } catch (e) {} }
    });
  })(document, 0);
  const frame = el.querySelector('iframe');
  const fr = frame ? frame.getBoundingClientRect() : null;
  const vv = window.visualViewport;
  const offset = Math.round(window.screenX || 0) + ',' + Math.round(window.screenY || 0);
  const vp = vv ? Math.round(vv.offsetLeft) + ',' + Math.round(vv.offsetTop) + ',' + Math.round(vv.width) + 'x' + Math.round(vv.height) : '-';
  const win = Math.round(outerWidth) + 'x' + Math.round(outerHeight) + '@' + Math.round(screenLeft) + ',' + Math.round(screenTop);
  const sc = Math.round(scrollX) + ',' + Math.round(scrollY);
  return (el.getAttribute('data-captcha') || '-') + '|el=' + Math.round(r.x) + ',' + Math.round(r.y) + ',' + Math.round(r.width) + ',' + Math.round(r.height)
    + '|iframe=' + (fr ? Math.round(fr.x) + ',' + Math.round(fr.y) + ',' + Math.round(fr.width) + ',' + Math.round(fr.height) : '-')
    + '|screen=' + offset + '|vv=' + vp + '|win=' + win + '|scroll=' + sc
    + '|vis=' + document.visibilityState + '|focus=' + document.hasFocus()
    + '|nested=' + (nested.length ? nested.join(';') : 'none');
})()
