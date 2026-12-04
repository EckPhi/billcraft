"use strict";
// Keep assets, API requests and previews beneath this installation's URL prefix.
function instancePath(path) {
  if (typeof path !== "string" || !path.startsWith("/") || path.startsWith("//")) return path;
  const prefix = new URL(".", location.href).pathname.replace(/\/$/, "");
  return prefix + path;
}
