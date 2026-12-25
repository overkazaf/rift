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

  // ── 7. 32-Tool Matrix category filter ──
  var tools32Grid = document.getElementById("tools32-grid");
  var tool32Pills = Array.prototype.slice.call(document.querySelectorAll("[data-tool32-filter]"));
  if (tools32Grid && tool32Pills.length) {
    var tool32Cards = Array.prototype.slice.call(tools32Grid.querySelectorAll(".tool32-card"));
    tool32Pills.forEach(function (btn) {
      btn.addEventListener("click", function () {
        var cat = btn.getAttribute("data-tool32-filter") || "all";
        tool32Pills.forEach(function (other) {
          other.setAttribute("aria-pressed", other === btn ? "true" : "false");
        });
        tool32Cards.forEach(function (card) {
          var tcat = card.getAttribute("data-tcat") || "";
          card.hidden = cat !== "all" && tcat !== cat;
        });
      });
    });
  }

  // ── 8. Bilingual EN / 中文 Switcher & +5 // terminal theme Runtime ──
  var I18N = {
    en: {
      "nav.agents": "agents",
      "nav.perf": "arch",
      "nav.gallery": "gallery",
      "nav.tools": "32-tools",
      "nav.compare": "compare",
      "nav.shortcuts": "keys",
      "nav.install": "install",
      "nav.eco": "ecosystem",
      "nav.star": "star",
      "hero.probe": "wgpu 0.2ms keystroke · 14-agent mission control · russh · 16MiB TimeWarp · 32 tools",
      "hero.title": "The GPU-first terminal workbench for <span class=\"hl\">AI coding agents</span>.",
      "hero.lede": "Native Rust speed powered by a zero-upload <code>wgpu</code> pipeline and a zero-idle-wakeup PTY engine. Orchestrate <strong>14 coding agents</strong> including <code>agy</code> and <code>pi</code>, connect via pure-Rust <code>russh</code> SSH, rewind terminal history with <strong>TimeWarp</strong>, and run <strong>32 non-blocking dev tools</strong> — zero accounts, zero telemetry.",
      "hero.ctaInstall": "[./install -> cargo build]",
      "hero.ctaTools": "[./explore-32-tools]",
      "hero.ctaAgents": "[./14-agent-control]",
      "hero.ctaGithub": "[github -> overkazaf/rift ↗]",
      "hero.note": "macOS &amp; Linux · Full CJK/IME · Open source MIT · <a href=\"https://github.com/overkazaf/rift/blob/master/README_CN.md\">中文 README</a> · <a href=\"https://ko-fi.com/john5555555555\">Support on Ko‑fi</a>",
      "m1.label": "Keystroke frame time",
      "m1.sub": "120×40 · 0.5 ms scroll · 2.1 ms repaint",
      "m2.label": "Idle PTY wakeups",
      "m2.sub": "Event-driven self-pipe poll(−1)",
      "m3.label": "Coding agents & async tools",
      "m3.sub": "14 agents (+ TOML) · 32 PGID dev tools",
      "m4.label": "Automated tests passing",
      "m4.sub": "GPU, PTY, SSH, CJK, agents & security",
      "arch.title": "System Architecture (~139k LOC Rust · 234 Files · Single Native Binary)",
      "tools32.title": "All 32 Built-In Developer Tools (Interactive Reference)",
      "cmp.kicker": "Honest Comparison",
      "cmp.title": "Where Rift fits alongside Ghostty, WezTerm, Warp & iTerm2.",
      "cmp.lede": "Ghostty, WezTerm, Warp, and iTerm2 are battle-tested terminals. Choose Rift when you want GPU-first native Rust speed combined with 14-agent Mission Control, pure-Rust SSH, 16 MiB TimeWarp, and 32 async dev tools — with zero account walls.",
      "eco.kicker": "Related Ecosystem",
      "eco.title": "Built alongside flagship developer & security workbenches.",
      "eco.lede": "Explore sibling native tools and reverse-engineering agents crafted by @overkazaf — designed to pair seamlessly inside Rift panes.",
      "eco.cap": "Capture · Analyze · Publish — HTTP(S) MITM proxy & 4-specialist autonomous RE workbench with LLM-ready JSONL export, sign inference & 5-lang codegen.",
      "eco.reagent": "Verifiable reverse-engineering & CTF agent with Planner/Executor/Researcher/Auditor routing, 5 Defenses, 34 pure-Go tools & 3D Forensic Theater.",
      "eco.vh": "Hybrid Ghidra High P-Code SSA & angr VEX/Z3 vulnerability detection and taint analysis workbench + headless SARIF scanner.",
      "eco.d810": "Ghidra MBA & OLLVM deobfuscation optimizer backed by 96 Mixed Boolean-Arithmetic rules and Z3 equivalence proofs.",
      "sup.title": "Open source, crafted in Rust, built in the open.",
      "sup.lede": "Star Rift on GitHub to follow releases, open an issue with feedback, or buy a coffee on Ko‑fi.",
      "sup.star": "[★ Star on GitHub]",
      "sup.kofi": "[☕ Support on Ko‑fi]"
    },
    zh: {
      "nav.agents": "agents",
      "nav.perf": "arch",
      "nav.gallery": "gallery",
      "nav.tools": "32-tools",
      "nav.compare": "compare",
      "nav.shortcuts": "keys",
      "nav.install": "install",
      "nav.eco": "ecosystem",
      "nav.star": "star",
      "hero.probe": "wgpu 0.2ms 按键上屏 · 14-agent 总控台 · russh 纯 Rust SSH · 16MiB TimeWarp · 32 异步工具",
      "hero.title": "面向 <span class=\"hl\">AI 编程智能体</span> 的 GPU 优先终端工作台。",
      "hero.lede": "基于零纹理上传 <code>wgpu</code> 管线与零空闲唤醒 PTY 内核的原生 Rust 极速体验。一站式纳管包括 <code>agy</code> 与 <code>pi</code> 在内的 <strong>14 款编程智能体</strong>，内置纯 Rust <code>russh</code> SSH、<strong>TimeWarp</strong> 屏幕时间旅行与 <strong>32 项非阻塞开发者工具</strong>——零账号、零遥测、本地优先。",
      "hero.ctaInstall": "[./install -> 立即安装]",
      "hero.ctaTools": "[./32-项内置工具]",
      "hero.ctaAgents": "[./14-智能体总控]",
      "hero.ctaGithub": "[github -> overkazaf/rift ↗]",
      "hero.note": "支持 macOS 与 Linux · 原生 CJK/IME 行内预编辑 · MIT 开源 · <a href=\"https://github.com/overkazaf/rift/blob/master/README_CN.md\">中文 README</a> · <a href=\"https://ko-fi.com/john5555555555\">Ko‑fi 赞助</a>",
      "m1.label": "单键上屏帧耗时",
      "m1.sub": "120×40 视口 · 0.5 ms 滚动 · 2.1 ms 全屏重绘",
      "m2.label": "空闲 PTY 唤醒次数",
      "m2.sub": "事件驱动自管道 poll(−1) 彻底休眠",
      "m3.label": "内置智能体与异步工具",
      "m3.sub": "14 款智能体 (+TOML) · 32 项进程组隔离工具",
      "m4.label": "自动化测试全绿",
      "m4.sub": "覆盖 GPU、PTY、SSH、CJK、多代理与安全门禁",
      "arch.title": "系统架构全景（~13.9 万行纯 Rust · 234 个源文件 · 单一原生二进制）",
      "tools32.title": "全部 32 项内置开发者工具（交互式分类速查）",
      "cmp.kicker": "客观横向对比",
      "cmp.title": "Rift 与 Ghostty、WezTerm、Warp 及 iTerm2 的定位对比。",
      "cmp.lede": "Ghostty、WezTerm、Warp 与 iTerm2 都是优秀的终端。当你既想要原生 Rust + wgpu 硬件极速，又需要 14 款 Agent 总控台、纯 Rust SSH、16 MiB 时间旅行与 32 项非阻塞工具且拒绝账号强制绑定时，选择 Rift。",
      "eco.kicker": "相关开源生态",
      "eco.title": "与旗舰级开发者工具及安全逆向工作台协同构建。",
      "eco.lede": "探索 @overkazaf 打造的原生开发与逆向安全工具矩阵——在 Rift 分屏窗格中无缝联动。",
      "eco.cap": "Capture · Analyze · Publish —— Go + Wails/Svelte 全平台 MITM 抓包与 4 专家逆向蜂群工作台，支持 LLM JSONL 导出、签名自动推断与 5 语言代码生成。",
      "eco.reagent": "可验证逆向工程与 CTF 智能体工作台：Planner/Executor/Researcher/Auditor 多角色路由、五道防线、34 个纯 Go 逆向工具与 3D 取证剧场。",
      "eco.vh": "融合 Ghidra High P-Code SSA 与 angr VEX/Z3 的原生二进制漏洞挖掘与污点分析工作台（支持 GUI 与无头 SARIF）。",
      "eco.d810": "基于 96 条混合布尔算术（MBA）规则与 Z3 等价性证明的 Ghidra OLLVM 反混淆优化引擎。",
      "sup.title": "纯 Rust 匠心构建，MIT 完全开源。",
      "sup.lede": "欢迎在 GitHub 点亮 Star 追踪新版本、提交 Issue 交流反馈，或在 Ko‑fi 上支持作者。",
      "sup.star": "[★ GitHub 点亮 Star]",
      "sup.kofi": "[☕ Ko‑fi 赞助支持]"
    }
  };

  var SECTION_HEADINGS = {
    "agents-title": {
      en: "14 first-class coding agents, one unified command center.",
      zh: "内置 14 款一等公民编程智能体，统一总控台跨窗格协同。"
    },
    "perf-title": {
      en: "Engineered for sub-millisecond keystrokes and zero idle burn.",
      zh: "为亚毫秒级按键响应与零空闲功耗而生。"
    },
    "gallery-title": {
      en: "Every pixel tuned for daily engineering work.",
      zh: "每一像素皆为日常高强度工程研发打磨。"
    },
    "core-title": {
      en: "32 built-in dev tools that never block your UI thread.",
      zh: "内置 32 项非阻塞开发者工具，绝不冻结 UI 主线程。"
    },
    "shortcuts-title": {
      en: "Commercial-grade shortcuts, fully rebindable.",
      zh: "商业级 macOS / Linux 双平台键位，支持完全自定义。"
    },
    "install-title": {
      en: "Build in one command or install <code>Rift.app</code>.",
      zh: "一条命令极速编译，或一键打包安装 <code>Rift.app</code>。",
      html: true
    },
    "ai-title": {
      en: "Bring your own model — or run 100% offline.",
      zh: "自带任意兼容大模型 API Key —— 或使用 Ollama 100% 离线运行。"
    },
    "faq-title": {
      en: "Common questions.",
      zh: "常见问题解答。"
    }
  };

  var currentLang = "en";

  function detectInitialLang() {
    var params = new URLSearchParams(window.location.search);
    var qLang = params.get("lang");
    if (qLang === "zh" || qLang === "en") return qLang;
    if (location.hash === "#zh" || location.hash === "#cn") return "zh";
    if (location.hash === "#en") return "en";
    try {
      var saved = localStorage.getItem("pref-lang") || localStorage.getItem("rift.docs.lang");
      if (saved === "zh" || saved === "en") return saved;
    } catch (_) {}
    return "en";
  }

  function applyLang(lang) {
    currentLang = lang === "zh" ? "zh" : "en";
    document.documentElement.lang = currentLang === "zh" ? "zh-CN" : "en";
    document.documentElement.setAttribute("data-lang", currentLang);
    var dict = I18N[currentLang];

    Array.prototype.forEach.call(document.querySelectorAll("[data-i18n]"), function (el) {
      var key = el.getAttribute("data-i18n");
      if (dict[key] !== undefined) el.textContent = dict[key];
    });
    Array.prototype.forEach.call(document.querySelectorAll("[data-i18n-html]"), function (el) {
      var key = el.getAttribute("data-i18n-html");
      if (dict[key] !== undefined) el.innerHTML = dict[key];
    });

    Object.keys(SECTION_HEADINGS).forEach(function (id) {
      var el = document.getElementById(id);
      if (!el) return;
      var entry = SECTION_HEADINGS[id];
      var val = entry[currentLang];
      if (!val) return;
      if (entry.html) el.innerHTML = val;
      else el.textContent = val;
    });

    Array.prototype.forEach.call(document.querySelectorAll('[data-action="toggle-lang"]'), function (btn) {
      btn.textContent = currentLang === "zh" ? "[EN]" : "[中文]";
    });
    try {
      localStorage.setItem("pref-lang", currentLang);
      localStorage.setItem("rift.docs.lang", currentLang);
    } catch (_) {}
  }

  Array.prototype.forEach.call(document.querySelectorAll('[data-action="toggle-lang"]'), function (btn) {
    btn.addEventListener("click", function () {
      applyLang(currentLang === "en" ? "zh" : "en");
    });
  });
  applyLang(detectInitialLang());

  // ── 9. Theme Toggle ([paper] <-> [crt] synced via localStorage('pref-theme')) ──
  function syncThemeLabel() {
    var cur = document.documentElement.getAttribute("data-theme") || "dark";
    Array.prototype.forEach.call(document.querySelectorAll('[data-action="toggle-theme"]'), function (btn) {
      btn.textContent = cur === "dark" ? "[paper]" : "[crt]";
      btn.title = cur === "dark" ? "Switch to Paper Terminal (Light)" : "Switch to CRT Phosphor (Dark)";
    });
  }
  Array.prototype.forEach.call(document.querySelectorAll('[data-action="toggle-theme"]'), function (btn) {
    btn.addEventListener("click", function () {
      var cur = document.documentElement.getAttribute("data-theme") || "dark";
      var next = cur === "dark" ? "light" : "dark";
      document.documentElement.setAttribute("data-theme", next);
      try { localStorage.setItem("pref-theme", next); } catch (_) {}
      syncThemeLabel();
    });
  });
  syncThemeLabel();

  // ── 10. Reading Progress Bar, Floating [^] top & Active Menu Tracking ──
  var prog = document.getElementById("reading-progress");
  var topBtn = document.getElementById("back-to-top");
  if (topBtn) {
    topBtn.addEventListener("click", function () {
      window.scrollTo({ top: 0, behavior: reduceMotion ? "auto" : "smooth" });
    });
  }

  var navLinks = Array.prototype.slice.call(document.querySelectorAll('.p5-menu a[href^="#"]'));
  var secPairs = navLinks.map(function (a) {
    var id = a.getAttribute("href").slice(1);
    return { a: a, el: id ? document.getElementById(id) : null };
  }).filter(function (x) { return x.el; });

  window.addEventListener("scroll", function () {
    if (prog) {
      var total = document.documentElement.scrollHeight - window.innerHeight;
      var pct = total > 0 ? Math.min(100, Math.max(0, (window.scrollY / total) * 100)) : 0;
      prog.style.width = pct + "%";
    }
    if (topBtn) {
      topBtn.classList.toggle("visible", window.scrollY > 360);
    }
    if (secPairs.length) {
      var pos = window.scrollY + 130;
      var cur = secPairs[0];
      secPairs.forEach(function (p) {
        if (p.el.offsetTop <= pos) cur = p;
      });
      secPairs.forEach(function (p) { p.a.classList.remove("active"); });
      if (cur) cur.a.classList.add("active");
    }
  }, { passive: true });

  // ── 11. Geek Keyboard Shortcuts (/ search, t theme, l lang) ──
  document.addEventListener("keydown", function (e) {
    if (lightbox && !lightbox.hidden) return;
    var tag = (e.target && e.target.tagName) ? e.target.tagName.toLowerCase() : "";
    if (tag === "input" || tag === "textarea" || e.metaKey || e.ctrlKey || e.altKey) {
      if (e.key === "Escape" && (tag === "input" || tag === "textarea")) e.target.blur();
      return;
    }
    if (e.key === "/") {
      var inp = document.querySelector(".p5-filter-input, input[type=\"search\"]");
      if (inp) { e.preventDefault(); inp.focus(); }
    } else if (e.key === "t") {
      var tb = document.querySelector('[data-action="toggle-theme"]');
      if (tb) tb.click();
    } else if (e.key === "l") {
      var lb = document.querySelector('[data-action="toggle-lang"]');
      if (lb) lb.click();
    }
  });
})();


