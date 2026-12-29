// SPDX-License-Identifier: AGPL-3.0-only

const cacheName = 'ndms-remote-shell-11';
const assets = ['/', '/client.js', '/theme.js', '/style.css', '/manifest.webmanifest', '/icon-192.png', '/icon-512.png'];

self.addEventListener('install', event => {
  event.waitUntil(caches.open(cacheName).then(cache => cache.addAll(assets)));
});

self.addEventListener('activate', event => {
  event.waitUntil(caches.keys().then(keys => Promise.all(
    keys.filter(key => key.startsWith('ndms-remote-shell-') && key !== cacheName)
      .map(key => caches.delete(key)),
  )));
});

self.addEventListener('fetch', event => {
  const url = new URL(event.request.url);
  if (event.request.method !== 'GET' || url.origin !== self.location.origin ||
      url.search || !assets.includes(url.pathname)) return;
  event.respondWith(fetch(event.request)
    .catch(() => caches.match(event.request).then(response => response ?? Response.error())));
});
