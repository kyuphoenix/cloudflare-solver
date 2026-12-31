function scriptJsonString(value) {
  return JSON.stringify(String(value)).replace(/</g, '\\u003c');
}

export function buildChallengeHtml({ sitekeys, cdata, action, parallelism = 1, staggerMs = 0 }) {
  const keys = Array.isArray(sitekeys) ? sitekeys : [sitekeys];
  const widgets = [];
  const renders = [];
  for (let i = 0; i < keys.length; i++) {
    for (let attempt = 0; attempt < parallelism; attempt++) {
      let options = `{sitekey:${scriptJsonString(keys[i])},callback:function(token){window.__tsSetToken(${i}, token);}`;
      if (cdata) options += `,cData:${scriptJsonString(cdata)}`;
      if (action) options += `,action:${scriptJsonString(action)}`;
      options += '}';
      widgets.push(`<div id="cf-turnstile-${i}-${attempt}" class="cf-turnstile" style="width:300px;height:65px"></div>`);
      const renderCall = `window.__tsWidgetIds[${i}].push(window.turnstile.render('#cf-turnstile-${i}-${attempt}', ${options}));`;
      if (staggerMs === 0) {
        renders.push(renderCall);
      } else {
        renders.push(`setTimeout(function(){ ${renderCall} }, ${attempt * staggerMs});`);
      }
    }
  }
  const html = `<!DOCTYPE html>
<html>
<head>
    <title>Challenge</title>
    <script>
window.__tsExpected = ${keys.length};
window.__tsTokens = new Array(window.__tsExpected).fill(null);
window.__tsWidgetIds = new Array(window.__tsExpected).fill(null).map(function() { return []; });
window.__tsTokenPromise = new Promise(function(resolve) { window.__tsResolveTokens = resolve; });
window.__tsRemoveWidgets = function(index) {
  var ids = window.__tsWidgetIds[index] || [];
  for (var i = 0; i < ids.length; i++) {
    try { window.turnstile.remove(ids[i]); } catch (e) {}
  }
  window.__tsWidgetIds[index] = [];
};
window.__tsSetToken = function(index, token) {
  if (window.__tsTokens[index]) return;
  window.__tsTokens[index] = token;
  window.__tsRemoveWidgets(index);
  var input = document.querySelector('input[name="ts-response"][data-index="' + index + '"]');
  if (!input) {
    input = document.createElement('input');
    input.type = 'hidden';
    input.name = 'ts-response';
    input.setAttribute('data-index', index);
    document.body.appendChild(input);
  }
  input.value = token;
  if (window.__tsTokens.every(function(value) { return value && value.length > 10; })) {
    window.__tsResolveTokens(JSON.stringify(window.__tsTokens));
  }
};
window.__tsRenderTurnstile = function() {
  if (!window.turnstile || typeof window.turnstile.render !== 'function') {
    setTimeout(window.__tsRenderTurnstile, 0);
    return;
  }
${renders.join('\n')}
};
    </script>
</head>
<body>
${widgets.join('\n')}
<script src="https://challenges.cloudflare.com/turnstile/v0/api.js?onload=__tsRenderTurnstile&render=explicit" async defer></script>
</body>
</html>`;
  return html;
}

export function buildRecaptchaHtml({ sitekey, action, enterprise }) {
  const scriptUrl = enterprise
    ? 'https://www.google.com/recaptcha/enterprise.js'
    : 'https://www.google.com/recaptcha/api.js';
  const apiExpression = enterprise
    ? 'window.grecaptcha && window.grecaptcha.enterprise'
    : 'window.grecaptcha';
  const executeOptions = action ? `{action:${scriptJsonString(action)}}` : 'undefined';
  return `<!DOCTYPE html>
<html>
<head>
    <meta charset="utf-8">
    <title>reCAPTCHA</title>
    <script>
window.__rcToken = '';
window.__rcErrors = [];
window.__rcEvents = [];
window.__rcLog = function(kind, detail) {
  window.__rcEvents.push(kind + '@' + Math.round(performance.now()) + (detail ? ':' + String(detail) : ''));
  var pre = document.getElementById('rc-events');
  if (pre) pre.textContent = window.__rcEvents.join(' | ');
};
window.__rcWrite = function(name, value) {
  var input = document.querySelector('input[name="' + name + '"]');
  if (!input) {
    input = document.createElement('input');
    input.type = 'hidden';
    input.name = name;
    document.body.appendChild(input);
  }
  input.value = value;
};
window.__rcApi = function() {
  var api = (${apiExpression});
  return api && typeof api.execute === 'function' ? api : null;
};
window.__rcExecute = function() {
  var api = window.__rcApi();
  if (!api) {
    setTimeout(window.__rcExecute, 0);
    return;
  }
  api.ready(function() {
    window.__rcLog('ready');
    api.execute(${scriptJsonString(sitekey)}, ${executeOptions})
      .then(function(token) {
        window.__rcLog('token');
        window.__rcToken = token;
        window.__rcWrite('rc-token', token);
      })
      .catch(function(err) {
        var message = String((err && err.message) || err);
        window.__rcLog('error', message);
        window.__rcErrors.push(message);
        window.__rcWrite('rc-errors', window.__rcErrors.join(' | '));
      });
  });
};
    </script>
</head>
<body>
<input type="hidden" name="rc-token">
<input type="hidden" name="rc-errors">
<pre id="rc-events"></pre>
<script src="${scriptUrl}?render=${sitekey}&onload=__rcExecute" async defer></script>
</body>
</html>`;
}
