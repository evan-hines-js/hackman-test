const snapshot = JSON.parse(byId("preview-data").textContent);
const path = (id = "") => "#" + id;
org = "octo";
role = "viewer";
document.querySelector(".brand").href = path();
document.querySelector("form").remove();
byId("org").replaceWith(el("span", org));
byId("account").textContent = "Read-only preview";
byId("back-link").href = path();
function renderSnapshot() {
  const entry = snapshot.runs[location.hash.slice(1)];
  byId("back").hidden = !entry;
  byId("title").textContent = "Workflow runs";
  document.title = "Workflow runs · Hackman";
  byId("message").textContent = "Sample workflows submitted to the Rust control plane. No runner was connected.";
  byId("content").replaceChildren(entry
    ? runView(entry.run, "data:application/xml;charset=utf-8," + encodeURIComponent(entry.xml))
    : historyView(snapshot.page, path));
}
window.addEventListener("hashchange", renderSnapshot);
renderSnapshot();
