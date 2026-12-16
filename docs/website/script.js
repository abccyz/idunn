// SPDX-License-Identifier: GPL-3.0-or-later

(() => {
  "use strict";

  const $ = (selector, root = document) => root.querySelector(selector);
  const $$ = (selector, root = document) => Array.from(root.querySelectorAll(selector));

  /* ------------------------------------------------------------------------
     Header — scroll state and mobile menu
     ------------------------------------------------------------------------ */

  const header = $(".site-header");
  const navToggle = $(".nav-toggle");
  const mobileMenu = $("#mobile-menu");

  const updateHeader = () => {
    header?.classList.toggle("scrolled", window.scrollY > 10);
  };

  updateHeader();
  window.addEventListener("scroll", updateHeader, { passive: true });

  const setMenuOpen = (open) => {
    if (!navToggle || !mobileMenu) return;
    navToggle.setAttribute("aria-expanded", String(open));
    navToggle.setAttribute("aria-label", open ? "关闭导航菜单" : "打开导航菜单");
    mobileMenu.hidden = !open;
  };

  navToggle?.addEventListener("click", () => {
    setMenuOpen(navToggle.getAttribute("aria-expanded") !== "true");
  });

  $$("a", mobileMenu ?? document.createElement("div")).forEach((link) => {
    link.addEventListener("click", () => setMenuOpen(false));
  });

  document.addEventListener("click", (event) => {
    if (!mobileMenu || mobileMenu.hidden) return;
    const target = event.target;
    if (
      target instanceof Node &&
      !mobileMenu.contains(target) &&
      !navToggle?.contains(target)
    ) {
      setMenuOpen(false);
    }
  });

  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && mobileMenu && !mobileMenu.hidden) {
      setMenuOpen(false);
      navToggle?.focus();
    }
  });

  window.addEventListener("resize", () => {
    if (window.innerWidth > 880 && mobileMenu && !mobileMenu.hidden) {
      setMenuOpen(false);
    }
  });

  /* ------------------------------------------------------------------------
     Accessible tab groups (hero preview + how-it-works stages)
     ------------------------------------------------------------------------ */

  const initTabs = (tabSelector, onActivate) => {
    const tabs = $$(tabSelector);
    if (tabs.length === 0) return;

    const activate = (tab, moveFocus = false) => {
      tabs.forEach((item) => {
        const selected = item === tab;
        item.setAttribute("aria-selected", String(selected));
        item.tabIndex = selected ? 0 : -1;
        const panel = document.getElementById(item.getAttribute("aria-controls") ?? "");
        if (panel) panel.hidden = !selected;
      });

      if (moveFocus) tab.focus();
      onActivate?.(tab);
    };

    tabs.forEach((tab, index) => {
      tab.addEventListener("click", () => activate(tab));

      tab.addEventListener("keydown", (event) => {
        let nextIndex = null;

        if (event.key === "ArrowRight" || event.key === "ArrowDown") {
          nextIndex = (index + 1) % tabs.length;
        } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
          nextIndex = (index - 1 + tabs.length) % tabs.length;
        } else if (event.key === "Home") {
          nextIndex = 0;
        } else if (event.key === "End") {
          nextIndex = tabs.length - 1;
        }

        if (nextIndex !== null) {
          event.preventDefault();
          activate(tabs[nextIndex], true);
        }
      });
    });
  };

  const shotCopy = {
    dashboard: {
      caption: "宿主、目标、会话一屏掌握；环境检查与运行参数触手可及。",
      index: "01 / 03",
    },
    wizard: {
      caption: "从准备到运行的四步向导，把首次安装拆成清晰的进度。",
      index: "02 / 03",
    },
    install: {
      caption: "macOS 安装器就在 Idunn 窗口里运行，键鼠操作直接转发。",
      index: "03 / 03",
    },
  };

  const shotCaption = $("#shot-caption");
  const shotIndex = $("#shot-index");

  initTabs(".shot-tab", (tab) => {
    const copy = shotCopy[tab.dataset.shot ?? ""];
    if (!copy) return;
    if (shotCaption) shotCaption.textContent = copy.caption;
    if (shotIndex) shotIndex.textContent = copy.index;
  });

  initTabs(".stage-tab");

  /* ------------------------------------------------------------------------
     Navigation — highlight the section currently in view
     ------------------------------------------------------------------------ */

  const navLinks = $$(".site-nav a[href^='#']");
  const navSections = navLinks
    .map((link) => document.getElementById((link.getAttribute("href") ?? "").slice(1)))
    .filter(Boolean);

  if ("IntersectionObserver" in window && navSections.length > 0) {
    const navObserver = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (!entry.isIntersecting) return;
          const hash = `#${entry.target.id}`;
          navLinks.forEach((link) => {
            link.classList.toggle("is-active", link.getAttribute("href") === hash);
          });
        });
      },
      { rootMargin: "-38% 0px -54% 0px", threshold: 0 },
    );

    navSections.forEach((section) => navObserver.observe(section));
  }

  /* ------------------------------------------------------------------------
     Reveal on scroll
     ------------------------------------------------------------------------ */

  const revealItems = $$(".reveal");
  const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  if (reduceMotion || !("IntersectionObserver" in window)) {
    revealItems.forEach((item) => item.classList.add("is-visible"));
  } else {
    const revealObserver = new IntersectionObserver(
      (entries, observer) => {
        entries.forEach((entry) => {
          if (!entry.isIntersecting) return;
          entry.target.classList.add("is-visible");
          observer.unobserve(entry.target);
        });
      },
      { rootMargin: "0px 0px -8% 0px", threshold: 0.05 },
    );

    revealItems.forEach((item) => revealObserver.observe(item));
  }

  /* ------------------------------------------------------------------------
     FAQ — keep one answer open at a time
     ------------------------------------------------------------------------ */

  const faqItems = $$(".faq-item");

  faqItems.forEach((item) => {
    item.addEventListener("toggle", () => {
      if (!item.open) return;
      faqItems.forEach((other) => {
        if (other !== item && other.open) other.open = false;
      });
    });
  });

  /* ------------------------------------------------------------------------
     Copy-to-clipboard buttons
     ------------------------------------------------------------------------ */

  const copyText = async (text) => {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
      return;
    }

    const helper = document.createElement("textarea");
    helper.value = text;
    helper.setAttribute("readonly", "");
    helper.style.position = "fixed";
    helper.style.top = "-1000px";
    helper.style.opacity = "0";
    document.body.appendChild(helper);
    helper.select();

    const copied = document.execCommand("copy");
    helper.remove();

    if (!copied) throw new Error("copy failed");
  };

  $$(".copy-btn").forEach((button) => {
    const label = $("span", button);
    if (!label) return;

    let copyTimer;

    button.addEventListener("click", async () => {
      const original = label.textContent ?? "复制";

      try {
        await copyText(button.dataset.copy ?? "");
        label.textContent = "已复制";
        button.classList.add("is-copied");
      } catch {
        label.textContent = "请手动复制";
        button.classList.remove("is-copied");

        const code = button.closest(".deps-line")?.querySelector("code");
        if (code) {
          const range = document.createRange();
          range.selectNodeContents(code);
          const selection = window.getSelection();
          selection?.removeAllRanges();
          selection?.addRange(range);
        }
      }

      window.clearTimeout(copyTimer);
      copyTimer = window.setTimeout(() => {
        label.textContent = original;
        button.classList.remove("is-copied");
      }, 1800);
    });
  });
})();
