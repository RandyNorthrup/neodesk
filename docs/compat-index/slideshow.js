// SPDX-License-Identifier: MIT
// Screenshot slideshow at the top of the site. Without JavaScript the first screenshot stays in place.

const SLIDE_MS = 4500;

function initSlideshow(root) {
  const slides = [...root.querySelectorAll(".slide")];
  const controls = root.querySelector(".slide-controls");
  const dotsBox = root.querySelector(".slide-dots");
  const toggle = root.querySelector('[data-slide="toggle"]');
  let index = 0;
  let timer = null;
  const canHover = matchMedia("(hover: hover)");
  let playing = !matchMedia("(prefers-reduced-motion: reduce)").matches;

  const load = (i) => {
    const img = slides[(i + slides.length) % slides.length].querySelector("img");
    if (img.dataset.src) {
      img.src = img.dataset.src;
      delete img.dataset.src;
    }
  };

  const dots = slides.map((slide, i) => {
    const dot = document.createElement("button");
    dot.type = "button";
    dot.className = "slide-dot";
    dot.setAttribute("aria-label", `Show ${slide.querySelector("figcaption").textContent}`);
    dot.addEventListener("click", () => {
      show(i);
      schedule();
    });
    dotsBox.append(dot);
    return dot;
  });

  function show(i) {
    index = (i + slides.length) % slides.length;
    load(index);
    slides.forEach((slide, n) => {
      slide.classList.toggle("is-active", n === index);
      slide.setAttribute("aria-hidden", String(n !== index));
      dots[n].setAttribute("aria-current", String(n === index));
    });
    load(index + 1);
  }

  // Someone is looking at a slide or using the controls: keep it still until they leave.
  const isHeld = () => (canHover.matches && root.matches(":hover")) || root.querySelector(":focus-visible") !== null;

  function schedule() {
    clearInterval(timer);
    const running = playing && !document.hidden && !isHeld();
    timer = running ? setInterval(() => show(index + 1), SLIDE_MS) : null;
    toggle.textContent = playing ? "\u275A\u275A" : "\u25B6";
    toggle.setAttribute("aria-label", playing ? "Pause slideshow" : "Play slideshow");
  }

  controls.addEventListener("click", (event) => {
    const action = event.target.closest("[data-slide]")?.dataset.slide;
    if (action === "prev") show(index - 1);
    if (action === "next") show(index + 1);
    if (action === "toggle") playing = !playing;
    if (action) schedule();
  });
  root.addEventListener("mouseenter", schedule);
  root.addEventListener("mouseleave", schedule);
  root.addEventListener("focusin", schedule);
  root.addEventListener("focusout", () => setTimeout(schedule));
  document.addEventListener("visibilitychange", schedule);

  controls.hidden = false;
  show(0);
  schedule();
}

initSlideshow(document.getElementById("slideshow"));
