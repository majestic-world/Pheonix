function () {
  'use strict';
  if (!(this instanceof Element) || this.ownerDocument !== document || this.getRootNode() !== document || this.matches('iframe,frame')) return null;
  const element = this;
  const tag = element.localName;
  const privateContent = '[contenteditable]:not([contenteditable="false"]),script,style,template';
  const editable = `input,textarea,select,option,${privateContent}`;
  let clipped = false;
  const clip = (s, n) => {
    if (s.length <= n) return s;
    clipped = true;
    return s.slice(0, /[\uD800-\uDBFF]/.test(s[n - 1]) ? n - 1 : n);
  };
  const clean = text => clip(text.replace(/[\s\0]+/g,' ').trim(),160);
  const alt = node => node.matches('img,area,input[type="image"]') ? node.getAttribute('alt') : '';
  let visits = 128;
  const hidden = '[aria-hidden="true" i],[hidden]';
  function isHiddenRoot(node) {
    if (node.closest(hidden)) return true;
    for (let n = node; n; n = n.parentElement) {
      const css = getComputedStyle(n);
      if (css.display === 'none' || (n === node && css.visibility !== 'visible')) return true;
    }
    return false;
  }
  const selectedHidden = isHiddenRoot(element);
  function label(node, referenced = false) {
    if (!node || node.isContentEditable || node.closest(editable)) return '';
    // Only an explicitly referenced hidden label contributes its hidden subtree.
    const hiddenRoot = node === element ? selectedHidden : isHiddenRoot(node);
    if (hiddenRoot && !referenced) return '';
    let text = '';
    function walk(n, visible) {
      if (visits <= 0 || text.length >= 160) { clipped = true; return; }
      --visits;
      if (n.nodeType === Node.TEXT_NODE) {
        if (visible) text += ' ' + clip(n.nodeValue,160);
        return;
      }
      if (n.nodeType !== Node.ELEMENT_NODE || n.matches(editable)) return;
      if (!hiddenRoot) {
        if (n.matches(hidden)) return;
        const css = getComputedStyle(n);
        if (css.display === 'none') return;
        // A child can restore visibility; display:none prunes the entire subtree.
        visible = css.visibility === 'visible';
      }
      const part = visible && alt(n);
      if (part) text += ' ' + clip(part,160);
      for (let child = n.firstChild; child; child = child.nextSibling) {
        if (visits <= 0 || text.length >= 160) { clipped = true; break; }
        walk(child, visible);
      }
    }
    walk(node, true);
    return clean(text);
  }
  function labels(nodes, referenced = false) {
    let text = '', count = 0;
    for (const node of nodes) {
      if (++count > 128 || visits <= 0 || text.length >= 160) { clipped = true; break; }
      const part = label(node, referenced);
      if (part) text += (text ? ' ' : '') + part;
    }
    return clean(text);
  }
  function* references() {
    const ids = element.getAttribute('aria-labelledby') || '';
    for (const [id] of ids.matchAll(/\S+/g)) yield document.getElementById(id);
  }
  const name = element.isContentEditable || selectedHidden || element.closest(privateContent) ? '' : labels(references(), true)
    || clean(clip(element.getAttribute('aria-label') || '',160))
    || labels(element.labels || []) || clean(clip(alt(element) || '',160)) || label(element);
  // Structural selectors never embed user IDs, hrefs, field names or attribute values.
  function position(node) {
    let prev = node.previousElementSibling;
    if (!prev) return ':first-child';
    let next = node.nextElementSibling;
    if (!next) return ':last-child';
    for (let ordinal = 2; ; ++ordinal) {
      prev = prev.previousElementSibling;
      if (!prev) return `:nth-child(${ordinal})`;
      next = next.nextElementSibling;
      if (!next) return `:nth-last-child(${ordinal})`;
    }
  }
  const path = [];
  for (let n = element; n; n = n.parentElement) {
    // Tags are optional in a structural selector; never repeat a giant custom name.
    const hint = n.localName.length <= 80 ? CSS.escape(n.localName) : '';
    path.push(`${hint}${position(n)}`);
    if (path.length > 96) return null;
  }
  path.reverse();
  let selector = path.join(' > ');
  if (selector.length > 1024) {
    // Keep the leaf hint and exact positions; ancestor names are redundant.
    selector = path.map((step,i) => i === path.length-1 ? step : step.slice(step.lastIndexOf(':'))).join(' > ');
  }
  const role = clip(element.getAttribute('role') || tag,64).replace(/[\s\0]+/g,' ').trim();
  const shell = document.createElement('span');
  // Serialize inert strings, never clone a custom element or its subtree.
  const escape = s => { shell.textContent = s; return shell.innerHTML.replace(/"/g,'&quot;'); };
  const open = `<${tag}${element.hasAttribute('role') ? ` role="${escape(role)}"` : ''}>`;
  const isVoid = element.namespaceURI === 'http://www.w3.org/1999/xhtml' && /^(area|base|br|col|embed|hr|img|input|link|meta|param|source|track|wbr)$/.test(tag);
  const html = isVoid ? open : `${open}${escape(name)}</${tag}>`;
  const computed = getComputedStyle(element), styles = {};
  for (const key of ['display','width','height','padding','margin','gap','align-items','justify-content','font-size','font-weight','line-height','color','background-color']) styles[key] = clip(computed.getPropertyValue(key),96);
  return {tag:clip(tag,80),role,name,selector,html,styles,clipped};
}
