// Not upstream. What another app of a phone shares with the panel, once the panel is on its
// home screen, comes as a form (`share_target`, server/src/routes/install.rs). It is kept here,
// in this browser, until the panel has shown it (server/web/src/library/shared.ts). Nothing else
// passes through this worker: that one address is its whole scope.
const KEPT = "modlight-shared";

self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("fetch", (event) => {
  if (event.request.method === "POST") event.respondWith(take(event.request));
});

async function take(request) {
  const share = `/dashboard/share/${Date.now()}`;
  try {
    await keep(share, await request.formData());
    return Response.redirect("/dashboard#shared", 303);
  } catch {
    // All of it or nothing.
    await drop(share).catch(() => {});
    return Response.redirect("/dashboard#not-shared", 303);
  }
}

async function keep(share, form) {
  const files = form.getAll("files").filter((file) => file instanceof File);
  const [title, text, url] = ["title", "text", "url"].map((name) => String(form.get(name) ?? "").trim());
  const kept = await caches.open(KEPT);
  for (const [n, file] of files.entries()) {
    const headers = {
      "Content-Type": file.type || "application/octet-stream",
      "X-Name": encodeURIComponent(file.name),
      "X-Modified": String(file.lastModified),
    };
    await kept.put(`${share}/${n}`, new Response(file, { headers }));
  }
  // The words beside files are their names, as a rule.
  if (files.length === 0 && (title || text || url)) {
    await kept.put(`${share}/words`, Response.json({ title, text, url }));
  }
}

async function drop(share) {
  const kept = await caches.open(KEPT);
  for (const request of await kept.keys()) {
    if (new URL(request.url).pathname.startsWith(`${share}/`)) await kept.delete(request);
  }
}
