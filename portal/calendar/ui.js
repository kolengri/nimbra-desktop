export function element(tag, attributes = {}, ...children) {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  node.append(...children);
  return node;
}

export function button(label, action, attrs = {}) {
  const control = element("button", { type: "button", ...attrs }, label);
  if (action) control.addEventListener("click", action);
  return control;
}

export function status() {
  return element("p", { role: "status", "aria-live": "polite", hidden: "" });
}

export function tell(target, message) {
  target.hidden = !message;
  target.textContent = message;
}

export function requestId() {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
  return hex.replace(/^(........)(....)(....)(....)/, "$1-$2-$3-$4-");
}
