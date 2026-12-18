// Provider marks, shared by the panel (main.js) and the settings window.
// Plain script (no modules), loaded before the page's own script.

const LOGOS = {
  claude: `<svg viewBox="0 0 32 32" aria-hidden="true">${Array.from({ length: 12 }, (_, i) => {
    const a = (i * Math.PI) / 6, r1 = 4.5, r2 = i % 2 ? 12 : 14.5;
    return `<line x1="${16 + r1 * Math.sin(a)}" y1="${16 - r1 * Math.cos(a)}" x2="${16 + r2 * Math.sin(a)}" y2="${16 - r2 * Math.cos(a)}" stroke="#f26b3a" stroke-width="2.8" stroke-linecap="round"/>`;
  }).join("")}</svg>`,
  codex: `<svg viewBox="0 0 32 32" aria-hidden="true" fill="none" stroke="#f4f5f7" stroke-width="2">${[0, 60, 120]
    .map((d) => `<rect x="10" y="3.5" width="12" height="25" rx="6" transform="rotate(${d} 16 16)"/>`)
    .join("")}</svg>`,
};

// TKN View's own mark (assets/logo/tkn-view-mint-amber-icon.png): two
// bars, mint over amber, on grey tracks. Drawn here so it's crisp at any size.
const TKN_MARK = `<svg class="tkn-mark" viewBox="0 0 32 22" aria-hidden="true">
  <rect x="1" y="2" width="30" height="7" rx="3.5" fill="#5d6472"/><rect x="1" y="2" width="22" height="7" rx="3.5" fill="#5cf096"/>
  <rect x="1" y="13" width="30" height="7" rx="3.5" fill="#5d6472"/><rect x="1" y="13" width="14" height="7" rx="3.5" fill="#ffbf3c"/>
</svg>`;

/** Mark + "TKN View" side by side (the wordmark's colours). */
const TKN_LOGO = `<span class="tkn-logo">${TKN_MARK}<span class="tkn-word"><b>TKN</b> <i>View</i></span></span>`;

// Pay-per-use Claude Code (an API key or a Console login): Claude's mark.
LOGOS["claude-api"] = LOGOS.claude;
