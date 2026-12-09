const input = document.querySelector("input"), pick = document.getElementById("pick"), list = document.getElementById("list"), done = document.getElementById("done");
const add = (tag, to, text) => { const e = to.appendChild(document.createElement(tag)); e.textContent = text; return e; };
// One file a request, as its raw body: there is no form data to take apart on the other side.
const send = (file, bar) => new Promise((ok) => {
  const r = new XMLHttpRequest();
  r.open("POST", base + "upload");
  let name = "file";
  try { name = encodeURIComponent(file.name); } catch {}
  r.setRequestHeader("X-Name", name);
  r.upload.onprogress = (e) => { if (e.lengthComputable) bar.value = e.loaded / Math.max(e.total, 1); };
  r.onload = () => ok(r.status === 200 ? "Sent" : "Not sent. " + (r.responseText || "The transfer has ended"));
  r.onerror = () => ok("Not sent. The connection was lost or the transfer has ended");
  r.send(file);
});
input.onchange = async () => {
  const rows = [...input.files].map((file) => {
    const row = add("div", add("li", list, ""), "");
    add("bdi", row, file.name);
    const state = add("small", row, "Waiting");
    state.setAttribute("role", "status");
    return { file, row, state };
  });
  input.value = "";
  input.disabled = done.disabled = true;
  pick.setAttribute("aria-disabled", "true");
  for (const { file, row, state } of rows) {
    if (file.size > most) { state.textContent = "Not sent. That file is too large"; continue; }
    const bar = add("progress", row, "");
    bar.setAttribute("aria-label", "Progress");
    state.textContent = "Sending";
    state.textContent = await send(file, bar);
    bar.remove();
  }
  input.disabled = done.disabled = false;
  pick.removeAttribute("aria-disabled");
};
done.onclick = () => {
  const end = () => { document.body.textContent = ""; add("h1", document.body, "Done"); add("p", document.body, "You can close this page."); };
  const r = new XMLHttpRequest();
  r.open("POST", base + "done");
  r.onloadend = end;
  r.send();
};
