// Rift GitHub Pages interactivity: zero dependencies, keyboard-accessible.
(function () {
  "use strict";

  var reduceMotion = Boolean(
    window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );

  // ── 1. Mobile navigation drawer ──
  var navToggle = document.getElementById("nav-toggle");
  var navMenu = document.getElementById("nav-menu");
  if (navToggle && navMenu) {
    var setMenuOpen = function (open) {
      navMenu.classList.toggle("open", open);
      navToggle.setAttribute("aria-expanded", open ? "true" : "false");
    };
    navToggle.addEventListener("click", function () {
      setMenuOpen(!navMenu.classList.contains("open"));
    });
    Array.prototype.forEach.call(navMenu.querySelectorAll("a"), function (link) {
      link.addEventListener("click", function () {
        setMenuOpen(false);
      });
    });
    document.addEventListener("keydown", function (e) {
      if (e.key === "Escape" && navMenu.classList.contains("open")) {
        setMenuOpen(false);
        navToggle.focus();
      }
    });
  }

  // ── 2. Hero animated block demo ──
  var demo = document.getElementById("demo");
  var replayBtn = document.getElementById("replay");
  var demoTimers = [];
  var demoPlayed = false;

  function later(fn, ms) {
    demoTimers.push(setTimeout(fn, ms));
  }

  function clearDemoTimers() {
    demoTimers.forEach(clearTimeout);
    demoTimers = [];
  }

  function runHeroDemo() {
    if (!demo) return;
    clearDemoTimers();
    if (reduceMotion) {
      demo.classList.remove("anim");
      if (replayBtn) replayBtn.hidden = true;
      return;
    }

    var nodes = Array.prototype.slice.call(demo.querySelectorAll("[data-step],[data-type]"));
    nodes.forEach(function (el) {
      el.classList.remove("on", "typing");
      if (el.hasAttribute("data-type")) {
        if (el._full == null) el._full = el.textContent;
        el.textContent = "";
      }
    });

    demo.classList.add("anim");
    if (replayBtn) replayBtn.hidden = true;

    var t = 320;
    nodes.forEach(function (el) {
      if (el.hasAttribute("data-type")) {
        var text = el._full;
        var speed = el.hasAttribute("data-fast") ? 14 : 38;
        later(function () {
          el.classList.add("typing");
        }, t);
        for (var i = 1; i <= text.length; i++) {
          (function (n) {
            later(function () {
              el.textContent = text.slice(0, n);
            }, t + n * speed);
          })(i);
        }
        t += text.length * speed + 320;
        later(function () {
          el.classList.remove("typing");
        }, t - 50);
      } else {
        later(function () {
          el.classList.add("on");
        }, t);
        t += el.classList.contains("out") ? 460 : 260;
      }
    });

    later(function () {
      if (replayBtn) replayBtn.hidden = false;
    }, t + 320);
    demoPlayed = true;
  }

  if (replayBtn) {
    replayBtn.addEventListener("click", runHeroDemo);
  }

  // ── 3. Generic WAI-ARIA tablists (Hero stage, AI setup, etc.) ──
  function initTablist(tablist, onSelect) {
    var tabs = Array.prototype.slice.call(tablist.querySelectorAll('[role="tab"]'));
    if (!tabs.length) return;

    function activate(tab, moveFocus) {
      tabs.forEach(function (t) {
        var active = t === tab;
        t.setAttribute("aria-selected", active ? "true" : "false");
        t.tabIndex = active ? 0 : -1;
        var panelId = t.getAttribute("aria-controls");
        if (panelId) {
          var panel = document.getElementById(panelId);
          if (panel) panel.hidden = !active;
        }
      });
      if (moveFocus) tab.focus();
      if (typeof onSelect === "function") onSelect(tab);
    }

    tabs.forEach(function (tab, idx) {
      tab.addEventListener("click", function () {
        activate(tab, false);
      });
      tab.addEventListener("keydown", function (e) {
        var nextIdx = null;
        if (e.key === "ArrowRight") nextIdx = (idx + 1) % tabs.length;
        else if (e.key === "ArrowLeft") nextIdx = (idx - 1 + tabs.length) % tabs.length;
        else if (e.key === "Home") nextIdx = 0;
        else if (e.key === "End") nextIdx = tabs.length - 1;
        if (nextIdx !== null) {
          e.preventDefault();
          activate(tabs[nextIdx], true);
        }
      });
    });
  }

  Array.prototype.forEach.call(document.querySelectorAll('[role="tablist"]'), function (tablist) {
    if (tablist.hasAttribute("data-gallery-tabs")) {
      var galleryGrid = document.getElementById("gallery-grid");
      initTablist(tablist, function (tab) {
        if (!galleryGrid) return;
        var filter = tab.getAttribute("data-filter") || "all";
        var cards = Array.prototype.slice.call(galleryGrid.querySelectorAll(".shot-card"));
        cards.forEach(function (card) {
          var cats = (card.getAttribute("data-cat") || "").split(/\s+/);
          card.hidden = filter !== "all" && cats.indexOf(filter) === -1;
        });
      });
    } else if (tablist.hasAttribute("data-stage-tabs")) {
      initTablist(tablist, function (tab) {
        if (tab.id === "stage-tab-demo" && !demoPlayed && !reduceMotion) {
          runHeroDemo();
        }
      });
    } else {
      initTablist(tablist);
    }
  });

  // ── 4. 14-Agent Matrix filter + search ──
  var agentGrid = document.getElementById("agent-grid");
  var agentSearch = document.getElementById("agent-search");
  var agentCount = document.getElementById("agent-count");
  var agentEmpty = document.getElementById("agent-empty");
  var agentPills = Array.prototype.slice.call(document.querySelectorAll("[data-agent-filter]"));

  if (agentGrid && agentPills.length) {
    var activeAgentFilter = "all";
    var agentCards = Array.prototype.slice.call(agentGrid.querySelectorAll(".agent-card"));
    var totalAgents = agentCards.length;

    var updateAgents = function () {
      var query = agentSearch ? agentSearch.value.trim().toLowerCase() : "";
      var visible = 0;

      agentCards.forEach(function (card) {
        var tags = (card.getAttribute("data-tags") || "").split(/\s+/);
        var hay = (card.getAttribute("data-search") || card.textContent || "").toLowerCase();
        var catMatch = activeAgentFilter === "all" || tags.indexOf(activeAgentFilter) !== -1;
        var textMatch = !query || hay.indexOf(query) !== -1;
        var show = catMatch && textMatch;
        card.hidden = !show;
        if (show) visible++;
      });

      if (agentCount) {
        agentCount.textContent = "Showing " + visible + " of " + totalAgents + " agents";
      }
      if (agentEmpty) {
        agentEmpty.hidden = visible > 0;
      }
    };

    agentPills.forEach(function (btn) {
      btn.addEventListener("click", function () {
        activeAgentFilter = btn.getAttribute("data-agent-filter") || "all";
        agentPills.forEach(function (other) {
          other.setAttribute("aria-pressed", other === btn ? "true" : "false");
        });
        updateAgents();
      });
    });

    if (agentSearch) {
      agentSearch.addEventListener("input", updateAgents);
    }

    updateAgents();
  }

  // ── 5. Copy-to-clipboard buttons ──
  function fallbackCopy(text) {
    var area = document.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.left = "-9999px";
    document.body.appendChild(area);
    area.select();
    try {
      document.execCommand("copy");
    } finally {
      document.body.removeChild(area);
    }
  }

  Array.prototype.forEach.call(document.querySelectorAll("[data-copy]"), function (btn) {
    btn.addEventListener("click", function () {
      var target = document.getElementById(btn.getAttribute("data-copy"));
      if (!target) return;
      var text = target.innerText.trim();
      var markCopied = function () {
        btn.textContent = "Copied ✓";
        btn.classList.add("copied");
        setTimeout(function () {
          btn.textContent = "Copy";
          btn.classList.remove("copied");
        }, 1500);
      };

      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(markCopied, function () {
          fallbackCopy(text);
          markCopied();
        });
      } else {
        fallbackCopy(text);
        markCopied();
      }
    });
  });

  // ── 6. Accessible Screenshot Lightbox ──
  var lightbox = document.getElementById("lightbox");
  var lbImg = document.getElementById("lb-img");
  var lbTitle = document.getElementById("lb-title");
  var lbCaption = document.getElementById("lb-caption");
  var lbCounter = document.getElementById("lb-counter");
  var lbPrev = document.getElementById("lb-prev");
  var lbNext = document.getElementById("lb-next");
  var lbClose = document.getElementById("lb-close");

  if (lightbox && lbImg && lbTitle && lbCaption) {
    var lbItems = [];
    var lbIndex = 0;
    var lbTrigger = null;

    var collectVisibleItems = function (preferred) {
      var all = Array.prototype.slice.call(document.querySelectorAll("[data-lightbox]"));
      var seen = {};
      var result = [];
      all.forEach(function (el) {
        if (el.closest("[hidden]")) return;
        var img = el.querySelector("img");
        var src = el.getAttribute("data-src") || (img ? img.getAttribute("src") : "");
        if (!src) return;
        if (seen[src] !== undefined) {
          if (el === preferred) result[seen[src]] = el;
          return;
        }
        seen[src] = result.length;
        result.push(el);
      });
      return result;
    };

    var renderLightbox = function () {
      var item = lbItems[lbIndex];
      if (!item) return;
      var img = item.querySelector("img");
      var src = item.getAttribute("data-src") || (img ? img.getAttribute("src") : "");
      var alt = (img && img.getAttribute("alt")) || item.getAttribute("data-title") || "";
      var title = item.getAttribute("data-title") || "Rift Screenshot";
      var caption = item.getAttribute("data-caption") || alt;

      lbImg.src = src;
      lbImg.alt = alt;
      lbTitle.textContent = title;
      lbCaption.textContent = caption;
      if (lbCounter) {
        lbCounter.textContent = lbIndex + 1 + " / " + lbItems.length;
      }
    };

    var openLightbox = function (trigger) {
      lbItems = collectVisibleItems(trigger);
      if (!lbItems.length) return;
      lbIndex = lbItems.indexOf(trigger);
      if (lbIndex === -1) lbIndex = 0;
      lbTrigger = trigger;
      renderLightbox();
      lightbox.hidden = false;
      document.body.classList.add("modal-open");
      if (lbClose) lbClose.focus();
    };

    var closeLightbox = function () {
      if (lightbox.hidden) return;
      lightbox.hidden = true;
      document.body.classList.remove("modal-open");
      if (lbTrigger && typeof lbTrigger.focus === "function") {
        lbTrigger.focus();
      }
      lbTrigger = null;
    };

    var stepLightbox = function (delta) {
      if (!lbItems.length) return;
      lbIndex = (lbIndex + delta + lbItems.length) % lbItems.length;
      renderLightbox();
    };

    Array.prototype.forEach.call(document.querySelectorAll("[data-lightbox]"), function (trigger) {
      trigger.addEventListener("click", function () {
        openLightbox(trigger);
      });
    });

    if (lbClose) lbClose.addEventListener("click", closeLightbox);
    if (lbPrev) lbPrev.addEventListener("click", function () { stepLightbox(-1); });
    if (lbNext) lbNext.addEventListener("click", function () { stepLightbox(1); });

    lightbox.addEventListener("click", function (e) {
      if (e.target === lightbox) closeLightbox();
    });

    document.addEventListener("keydown", function (e) {
      if (lightbox.hidden) return;
      if (e.key === "Escape") {
        e.preventDefault();
        closeLightbox();
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        stepLightbox(-1);
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        stepLightbox(1);
      }
    });
  }
})();
