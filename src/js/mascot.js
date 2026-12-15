const FACE = {
  idle: `
    <ellipse class="eye-blink" cx="82" cy="105" rx="7.5" ry="8.5" fill="var(--m-glow)"/>
    <ellipse class="eye-blink" cx="118" cy="105" rx="7.5" ry="8.5" fill="var(--m-glow)"/>
    <circle cx="79.5" cy="102" r="2.4" fill="#fff" opacity="0.9"/>
    <circle cx="115.5" cy="102" r="2.4" fill="#fff" opacity="0.9"/>
    <path d="M88 120q12 9 24 0" fill="none" stroke="var(--m-glow)" stroke-width="4" stroke-linecap="round"/>
    <ellipse cx="67" cy="118" rx="7" ry="4" fill="#c58fb4" opacity="0.4"/>
    <ellipse cx="133" cy="118" rx="7" ry="4" fill="#c58fb4" opacity="0.4"/>
  `,
  happy: `
    <path d="M72 107q10 -13 20 0" fill="none" stroke="var(--m-glow)" stroke-width="4.5" stroke-linecap="round"/>
    <path d="M108 107q10 -13 20 0" fill="none" stroke="var(--m-glow)" stroke-width="4.5" stroke-linecap="round"/>
    <path d="M86 118q14 14 28 0" fill="none" stroke="var(--m-glow)" stroke-width="4.5" stroke-linecap="round"/>
    <ellipse cx="64" cy="117" rx="8" ry="4.5" fill="#c58fb4" opacity="0.55"/>
    <ellipse cx="136" cy="117" rx="8" ry="4.5" fill="#c58fb4" opacity="0.55"/>
  `,
  angry: `
    <path d="M70 96l20 7" stroke="var(--m-glow)" stroke-width="4.5" stroke-linecap="round"/>
    <path d="M130 96l-20 7" stroke="var(--m-glow)" stroke-width="4.5" stroke-linecap="round"/>
    <ellipse cx="81" cy="109" rx="7" ry="6" fill="var(--m-glow)"/>
    <ellipse cx="119" cy="109" rx="7" ry="6" fill="var(--m-glow)"/>
    <path d="M88 126q12 -9 24 0" fill="none" stroke="var(--m-glow)" stroke-width="4" stroke-linecap="round"/>
  `,
  thinking: `
    <ellipse cx="82" cy="102" rx="7" ry="8" fill="var(--m-glow)"/>
    <ellipse cx="118" cy="102" rx="7" ry="8" fill="var(--m-glow)"/>
    <circle cx="84" cy="99" r="2.2" fill="#fff" opacity="0.9"/>
    <circle cx="120" cy="99" r="2.2" fill="#fff" opacity="0.9"/>
    <ellipse cx="103" cy="122" rx="4.5" ry="5" fill="none" stroke="var(--m-glow)" stroke-width="3"/>
    <circle class="thought-dot" cx="145" cy="72" r="4" fill="var(--m-glow)"/>
    <circle class="thought-dot" cx="154" cy="63" r="3" fill="var(--m-glow)"/>
    <circle class="thought-dot" cx="161" cy="55" r="2.2" fill="var(--m-glow)"/>
  `,
};

let serial = 0;

/**
 * Встроенный SVG-маскот. Не требует внешних файлов и анимируется через CSS.
 * @param {string} emotion idle|thinking|happy|angry
 */
export function mascotSVG(emotion = "idle") {
  const metal = `shell-${++serial}`;
  const face = FACE[emotion] || FACE.idle;
  return `
  <svg class="mascot emotion-${emotion}" viewBox="0 0 200 200" preserveAspectRatio="xMidYMid meet" role="img" aria-label="Glebus">
    <defs>
      <linearGradient id="${metal}" x1="30%" y1="0%" x2="65%" y2="100%">
        <stop stop-color="#fff"/>
        <stop offset=".23" stop-color="var(--m-body)"/>
        <stop offset=".46" stop-color="#eef6ff"/>
        <stop offset=".56" stop-color="var(--m-body-dark)"/>
        <stop offset=".81" stop-color="var(--m-body)"/>
        <stop offset=".95" stop-color="#fff"/>
        <stop offset="1" stop-color="var(--m-body-dark)"/>
      </linearGradient>
    </defs>
    <ellipse class="mascot-shadow" cx="100" cy="180" rx="42" ry="8" fill="#0a0710" opacity="0.5"/>
    <g class="mascot-float">
      <line x1="100" y1="54" x2="100" y2="28" stroke="var(--m-body-dark)" stroke-width="5" stroke-linecap="round"/>
      <circle cx="100" cy="25" r="7" fill="url(#${metal})" stroke="var(--m-body-dark)" stroke-width="3"/>
      <circle cx="100" cy="106" r="64" fill="url(#${metal})" stroke="var(--m-body-dark)" stroke-width="5"/>
      <ellipse cx="80" cy="76" rx="22" ry="11" fill="#ffffff" opacity="0.18" transform="rotate(-24 80 76)"/>
      <rect x="55" y="77" width="90" height="56" rx="23" fill="#0a121f" stroke="#ffffff" stroke-opacity="0.55" stroke-width="3"/>
      ${face}
    </g>
  </svg>`;
}
