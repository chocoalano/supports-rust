// Pengganti swagger-initializer.js bawaan: konfigurasinya sama, ditambah pemutar audio.
//
// Swagger UI menampilkan respons audio sebagai <audio src="URL permintaan">. Browser lalu
// meminta URL itu lagi dengan GET dan tanpa X-API-Key, padahal endpoint-nya POST, sehingga
// pemutarnya kosong. Di sini audionya diputar dari data respons yang sudah diterima.
window.onload = function () {
  var blobUrls = new WeakMap();

  function urlOf(blob) {
    if (!blobUrls.has(blob)) blobUrls.set(blob, URL.createObjectURL(blob));
    return blobUrls.get(blob);
  }

  // Objek {mime: "audio/...", base64: "..."} di mana pun di dalam balasan JSON (chat, pelatih, kuis).
  function embeddedAudio(node, path, found) {
    if (!node || typeof node !== "object" || found.length >= 10) return found;
    if (typeof node.base64 === "string" && /^audio\//i.test(node.mime || "")) {
      found.push({ label: path || "audio", src: "data:" + node.mime + ";base64," + node.base64 });
      return found;
    }
    Object.keys(node).forEach(function (key) {
      embeddedAudio(node[key], path ? path + "." + key : key, found);
    });
    return found;
  }

  function jsonAudio(content) {
    try {
      return embeddedAudio(JSON.parse(typeof content === "string" ? content : ""), "", []);
    } catch (e) {
      return [];
    }
  }

  var audioPlayback = function (system) {
    var h = system.React.createElement;

    function player(src, label, download) {
      return h(
        "div",
        { key: label, style: { margin: "8px 0" } },
        label ? h("div", { style: { fontSize: "12px", marginBottom: "4px" } }, label) : null,
        h("audio", { controls: true, src: src, style: { width: "100%" } }),
        download ? h("a", { href: src, download: download }, "Download file") : null
      );
    }

    return {
      wrapComponents: {
        responseBody: function (Original) {
          return function (props) {
            var type = props.contentType || "";
            if (/^audio\//i.test(type) && props.content instanceof Blob && props.content.size > 0) {
              var ext = type.indexOf("mpeg") >= 0 ? "mp3" : type.split("/")[1] || "audio";
              return h(
                "div",
                null,
                h("h5", null, "Response body"),
                player(urlOf(props.content), "", "suara." + ext)
              );
            }
            var embedded = /json/i.test(type) ? jsonAudio(props.content) : [];
            if (embedded.length === 0) return h(Original, props);
            return h(
              "div",
              null,
              h(Original, props),
              h("h5", null, "Audio dalam balasan"),
              embedded.map(function (item) {
                return player(item.src, item.label, null);
              })
            );
          };
        },
      },
    };
  };

  window.ui = SwaggerUIBundle({
    "dom_id": "#swagger-ui",
    "url": "/openapi.json",
    "deepLinking": true,
    "validatorUrl": "none",
    "layout": "StandaloneLayout",
    presets: [SwaggerUIBundle.presets.apis, SwaggerUIStandalonePreset],
    plugins: [SwaggerUIBundle.plugins.DownloadUrl, audioPlayback],
  });
};
