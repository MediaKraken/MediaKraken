// theater_tizen JS shim: the browser-context half of the Rust/WASM
// interop (see src/interop.rs for the contract). Written in conservative
// ES6 — no optional chaining / nullish coalescing — because Tizen 5.5's
// web engine predates them.
//
// Responsibilities:
//   - instantiate theater_tizen.wasm with the `env` imports the Rust side
//     declares, then hand it the startup blob (persisted settings + the
//     widget's page origin, which the admin needs for
//     MKWEBAPP_ALLOWED_ORIGINS / MKWEBAPP_CORS_ORIGINS),
//   - bridge fetch (cross-origin, credentials included — the session
//     cookie lives in the webview's jar), reporting outcomes through
//     mk_fetch_done / mk_fetch_failed with the body in the wasm scratch,
//   - forward remote-control keys (form-aware: inside a form the arrows
//     move focus between fields and Enter submits natively; the TV soft
//     keyboard owns typing),
//   - drive the <video> element (HLS src, play/pause/seek) and report its
//     events back to Rust,
//   - run the 250 ms tick that drives Rust's position reporter and HLS
//     readiness poll (WASM has no timer of its own),
//   - persist settings through localStorage.
"use strict";

(function () {
  var wasm = null;
  var stage = null;
  var player = null;

  // ---------------------------------------------------------------- memory

  function mem() {
    return new Uint8Array(wasm.memory.buffer);
  }

  // Write a JS string into the wasm scratch region; returns [ptr, len].
  // The Rust export called next consumes the bytes synchronously, so a
  // single scratch slot is enough (single-threaded wasm).
  function writeScratch(str) {
    var bytes = new TextEncoder().encode(str);
    var base = wasm.mk_scratch();
    mem().set(bytes, base);
    return [base, bytes.length];
  }

  function readStr(ptr, len) {
    return new TextDecoder().decode(mem().subarray(ptr, ptr + len));
  }

  function callExportWithStr(name, str) {
    var ref = writeScratch(str);
    wasm[name](ref[0], ref[1]);
  }

  // ---------------------------------------------------------------- imports

  var imports = {
    env: {
      // Start one async fetch; blob = METHOD\0URL\0BODY\0TIMEOUT_MS.
      mk_fetch: function (id, ptr, len) {
        var parts = readStr(ptr, len).split("\0");
        var method = parts[0] || "GET";
        var url = parts[1] || "";
        var body = parts[2] || "";
        var timeoutMs = parseInt(parts[3], 10) || 15000;
        var controller = new AbortController();
        var timer = setTimeout(function () {
          controller.abort();
        }, timeoutMs);
        fetch(url, {
          method: method,
          headers: { Accept: "application/json" },
          body: body ? body : undefined,
          // Cross-origin: the session cookie rides along (the server must
          // allow the widget origin — see README "Server deployment").
          credentials: "include",
          signal: controller.signal,
        }).then(
          function (resp) {
            clearTimeout(timer);
            return resp.text().then(function (text) {
              callExportWithStr2("mk_fetch_done", id, resp.status, text);
            });
          },
          function () {
            clearTimeout(timer);
            wasm.mk_fetch_failed(id);
          }
        );
      },

      // Replace the widget UI; keep what was typed across re-renders (the
      // dialog flow replaces #stage's content) and move DOM focus to the
      // .focused element so the TV soft keyboard / D-pad land correctly.
      mk_render: function (ptr, len) {
        var html = readStr(ptr, len);
        var saved = snapshotForms();
        stage.innerHTML = html;
        restoreForms(saved);
        var focused = stage.querySelector(".focused");
        if (focused) {
          if (focused.tagName === "INPUT" || focused.tagName === "BUTTON") {
            focused.focus({ preventScroll: true });
          }
          focused.scrollIntoView({ block: "nearest", inline: "nearest" });
        }
      },

      // One player command; blob = CMD or CMD\0ARG.
      mk_video: function (ptr, len) {
        var parts = readStr(ptr, len).split("\0");
        var cmd = parts[0];
        var arg = parts[1] || "";
        switch (cmd) {
          case "show":
            document.body.classList.add("playing");
            break;
          case "hide":
            document.body.classList.remove("playing");
            break;
          case "play":
            safePlay();
            break;
          case "pause":
            player.pause();
            break;
          case "toggle":
            if (player.paused) {
              safePlay();
            } else {
              player.pause();
            }
            break;
          case "stop":
            player.pause();
            player.removeAttribute("src");
            player.load();
            break;
          case "src":
            player.src = arg;
            player.load();
            break;
          case "seek":
            player.currentTime = parseFloat(arg) || 0;
            break;
          case "seekdelta":
            player.currentTime = Math.max(0, (player.currentTime || 0) + (parseFloat(arg) || 0));
            break;
          default:
            console.log("[theater_tizen] unknown video command: " + cmd);
        }
      },

      // Persist key/value pairs; blob = KEY\0VALUE\0... (empty value
      // removes the key).
      mk_storage: function (ptr, len) {
        var fields = readStr(ptr, len).split("\0");
        for (var i = 0; i + 1 < fields.length; i += 2) {
          var key = fields[i];
          var value = fields[i + 1];
          if (key === "") {
            continue;
          }
          if (value === "") {
            localStorage.removeItem(key);
          } else {
            localStorage.setItem(key, value);
          }
        }
      },

      mk_console: function (ptr, len) {
        console.log("[theater_tizen] " + readStr(ptr, len));
      },

      mk_exit: function () {
        try {
          tizen.application.getCurrentApplication().exit();
        } catch (e) {
          window.close();
        }
      },
    },
  };

  // mk_fetch_done takes (id, status, ptr, len): the body goes through the
  // scratch, the other two are plain numbers.
  function callExportWithStr2(name, id, status, str) {
    var bytes = new TextEncoder().encode(str);
    var base = wasm.mk_scratch();
    mem().set(bytes, base);
    wasm[name](id, status, base, bytes.length);
  }

  // Tizen's webview may refuse an unmuted play() without a user gesture
  // (the playback chain runs through async fetches, so the original
  // keypress is no longer "active"): log it — the remote's play/pause key
  // recovers.
  function safePlay() {
    var promise = player.play();
    if (promise && promise.catch) {
      promise.catch(function (err) {
        console.log("[theater_tizen] play() blocked (" + err + "); press play on the remote");
      });
    }
  }

  // ------------------------------------------------------- form snapshotting

  function snapshotForms() {
    var user = document.getElementById("login-user");
    var server = document.getElementById("server-url");
    if (!user && !server) {
      return null;
    }
    return {
      user: user ? user.value : null,
      pass: user ? (document.getElementById("login-pass") || { value: "" }).value : null,
      remember: user ? !!(document.getElementById("login-remember") || {}).checked : null,
      server: server ? server.value : null,
    };
  }

  function restoreForms(saved) {
    if (!saved) {
      return;
    }
    if (saved.user !== null) {
      var user = document.getElementById("login-user");
      if (user) {
        user.value = saved.user;
        var pass = document.getElementById("login-pass");
        if (pass) {
          pass.value = saved.pass || "";
        }
        var remember = document.getElementById("login-remember");
        if (remember) {
          remember.checked = saved.remember;
        }
      }
    }
    if (saved.server !== null) {
      var server = document.getElementById("server-url");
      if (server) {
        server.value = saved.server;
      }
    }
  }

  // ------------------------------------------------------------ key routing

  var NAV_CODES = { 37: 1, 38: 1, 39: 1, 40: 1, 32: 1, 461: 1, 13: 1 };

  function isInForm(element) {
    return !!(element && element.form);
  }

  function moveFormFocus(form, delta) {
    var focusables = form.querySelectorAll("input, button");
    var list = [];
    for (var i = 0; i < focusables.length; i++) {
      list.push(focusables[i]);
    }
    if (list.length === 0) {
      return;
    }
    var current = list.indexOf(document.activeElement);
    if (current < 0) {
      current = 0;
    }
    var next = (current + delta + list.length) % list.length;
    list[next].focus();
  }

  function handleKey(event, press) {
    if (!wasm) {
      return;
    }
    var code = event.keyCode;
    // i64 wasm parameters take BigInt (Chromium 67+; Tizen 5.5 qualifies).
    var now = BigInt(Math.round(performance.now()));
    wasm.mk_key(code, press ? 1 : 0, event.repeat ? 1 : 0, now);
    var inForm = isInForm(document.activeElement);
    if (inForm) {
      // Inside a form the browser owns typing (soft keyboard) and Enter
      // (implicit submit / button activation); only the up/down arrows
      // move focus between fields.
      if (press && !event.repeat && (code === 38 || code === 40)) {
        event.preventDefault();
        moveFormFocus(document.activeElement.form, code === 40 ? 1 : -1);
      }
      return;
    }
    // Outside a form: stop page scrolling and the Tizen default Back
    // behavior — Rust handles both (Back exits via tizen.application on
    // the views where the Roku channel exited the channel).
    if (press && NAV_CODES[code]) {
      event.preventDefault();
    }
  }

  // ------------------------------------------------------------ video bridge

  function wirePlayer() {
    player.addEventListener("play", function () {
      if (wasm) wasm.mk_video_event(1, 0);
    });
    player.addEventListener("pause", function () {
      if (wasm) wasm.mk_video_event(2, 0);
    });
    player.addEventListener("waiting", function () {
      if (wasm) wasm.mk_video_event(3, 0);
    });
    player.addEventListener("ended", function () {
      if (wasm) wasm.mk_video_event(4, 0);
    });
    player.addEventListener("error", function () {
      if (wasm) wasm.mk_video_event(5, player.error ? player.error.code : 0);
    });
    player.addEventListener("timeupdate", function () {
      if (wasm) wasm.mk_video_event(6, player.currentTime);
    });
    player.addEventListener("loadedmetadata", function () {
      if (wasm) wasm.mk_video_event(7, player.duration);
    });
    // 'playing' = first frames actually rendering: Rust applies the
    // armed resume seek here (seeking before that is unreliable on HLS).
    player.addEventListener("playing", function () {
      if (wasm) wasm.mk_video_event(8, 0);
    });
  }

  // -------------------------------------------------------------- startup

  function boot() {
    stage = document.getElementById("stage");
    player = document.getElementById("player");
    wirePlayer();

    // Form submission (native Enter / button activation) and the Cancel
    // button: delegate on #stage, whose listeners survive innerHTML
    // replacements.
    stage.addEventListener("submit", function (event) {
      event.preventDefault();
      if (!wasm) {
        return;
      }
      var form = event.target;
      if (form.id === "login-form") {
        var user = form.querySelector("#login-user");
        var pass = form.querySelector("#login-pass");
        var remember = form.querySelector("#login-remember");
        callExportWithStr(
          "mk_login_submit",
          (user ? user.value : "") +
            "\0" +
            (pass ? pass.value : "") +
            "\0" +
            (remember && remember.checked ? "1" : "0")
        );
      } else if (form.id === "server-form") {
        var server = form.querySelector("#server-url");
        callExportWithStr("mk_server_submit", server ? server.value : "");
      }
    });
    stage.addEventListener("click", function (event) {
      if (!wasm) {
        return;
      }
      if (event.target && event.target.id === "server-cancel") {
        wasm.mk_server_cancel();
      }
    });

    document.addEventListener("keydown", function (event) {
      handleKey(event, true);
    });
    document.addEventListener("keyup", function (event) {
      handleKey(event, false);
    });

    fetch("theater_tizen.wasm")
      .then(function (resp) {
        return resp.arrayBuffer();
      })
      .then(function (bytes) {
        return WebAssembly.instantiate(bytes, imports);
      })
      .then(function (result) {
        wasm = result.instance;
        // The widget's page origin: shown on the server-settings view and
        // logged at startup so an admin can paste it into the server's
        // MKWEBAPP_ALLOWED_ORIGINS / MKWEBAPP_CORS_ORIGINS.
        console.log("[theater_tizen] page origin: " + location.origin);
        var blob = [
          localStorage.getItem("ServerUrl") || "",
          localStorage.getItem("RememberUrl") || "",
          localStorage.getItem("RememberUser") || "",
          localStorage.getItem("RememberPass") || "",
          location.origin,
        ].join("\0");
        callExportWithStr("mk_startup", blob);
        // WASM has no timer: Rust's position reporter and HLS readiness
        // poll are driven from here. (i64 param -> BigInt.)
        setInterval(function () {
          if (wasm) {
            wasm.mk_tick(BigInt(Math.round(performance.now())));
          }
        }, 250);
      })
      .catch(function (err) {
        console.error("[theater_tizen] failed to start: " + err);
        stage.innerHTML =
          '<div class="view"><h1>MediaKraken</h1><p class="status">Failed to start: ' +
          err +
          "</p></div>";
      });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", boot);
  } else {
    boot();
  }
})();