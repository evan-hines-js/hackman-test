"use strict";
async function openDashboard() {
  const run = new URLSearchParams(location.search).get("run");
  const token = location.hash.slice(1);
  history.replaceState(null, "", "/view");
  const response = await fetch("/auth/view", {method:"POST", headers:{Authorization:"Bearer " + token}});
  if (!response.ok) throw Error("This viewer link is invalid or has expired. Open a new link from the lab launcher.");
  location.replace(run ? "/runs/" + encodeURIComponent(run) : "/");
}
openDashboard().catch(err => { document.getElementById("status").textContent = err.message; });
