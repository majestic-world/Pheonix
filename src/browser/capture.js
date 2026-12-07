function () {
  'use strict';
  if (!(this instanceof Element) || this.ownerDocument !== document || this.getRootNode() !== document || this.matches('iframe,frame')) return null;
  const element = this;
  const tag = element.localName;
  const editable = 'input,textarea,select,option,[contenteditable]:not([contenteditable="false"]),script,style,template';
  let clipped = false;
  const clip = (s, n) => { if (s.length > n) clipped = true; return s.slice(0,n); };
  function label(node) {
    if (!node || node.closest(editable)) return '';
    const walker = document.createTreeWalker(node, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
      acceptNode(n) { return n.nodeType === Node.ELEMENT_NODE && n.matches(editable) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT; }
    });
    let text = '', count = 0;
    while (walker.nextNode()) {
      if (++count > 128 || text.length >= 160) { clipped = true; break; }
      if (walker.currentNode.nodeType === Node.TEXT_NODE) text += ' ' + clip(walker.currentNode.nodeValue,160);
    }
    return clip(text.replace(/\s+/g,' ').trim(),160);
  }
  const name = element.isContentEditable ? '' : clip(element.getAttribute('aria-label') || label(document.getElementById(element.getAttribute('aria-labelledby')?.split(/\s+/)[0] || '')) || label(element.labels?.[0]) || label(element), 160);
  // Structural selectors never embed user IDs, hrefs, field names or attribute values.
  const path = [];
  for (let n = element; n; n = n.parentElement) {
    let ordinal = 1;
    for (let p = n.previousElementSibling; p; p = p.previousElementSibling) ++ordinal;
    path.unshift(`${CSS.escape(n.localName)}:nth-child(${ordinal})`);
    if (path.length > 96) return null;
    const selector = path.join(' > ');
    const matches = document.querySelectorAll(selector);
    if (matches.length === 1 && matches[0] === element) break;
  }
  const role = clip(element.getAttribute('role') || ({button:'button',a:'link',textarea:'textbox',select:'combobox',h1:'heading',h2:'heading'}[tag]) || tag,64);
  const shell = document.createElement('span');
  // Serialize inert strings, never clone a custom element or its subtree.
  const escape = s => { shell.textContent = s; return shell.innerHTML.replace(/"/g,'&quot;'); };
  const html = `<${tag}${element.hasAttribute('role') ? ` role="${escape(role)}"` : ''}>${escape(name)}</${tag}>`;
  const computed = getComputedStyle(element), styles = {};
  for (const key of ['display','width','height','padding','margin','gap','align-items','justify-content','font-size','font-weight','line-height','color','background-color']) styles[key] = clip(computed.getPropertyValue(key),96);
  return {tag:clip(tag,80),role,name,selector:path.join(' > '),html,styles,clipped};
}
