// Shared builders for the Burrowser mascot.
// The art follows one layer contract so mascot.css can animate it:
//   .bwm-ground                    mound and hole (static)
//   .bwm-fx-back                   amber rings behind the animal
//   .bwm-creature > .bwm-squash    the whole animal; moves in and out of the hole, clipped by the front lip
//   .bwm-ear-l / .bwm-ear-r, .bwm-body, .bwm-face, .bwm-brows, .bwm-muzzle
//   .bwm-eye-l / .bwm-eye-r > .bwm-glow, .bwm-socket, .bwm-iris, .bwm-pupil, .bwm-lid, .bwm-eye-closed
//   .bwm-paw-l / .bwm-paw-r        rest on the front lip (not clipped)
//   .bwm-fx                        dirt crumbs, zzz, alert marks (hidden unless a state shows them)
// Every id takes a prefix so several copies can live in one document.

export const INK = '#0B0F17';
export const GLOW = '#FFB224';

export function eyeDefs(p, side, cx, cy, r) {
  return `<clipPath id="${p}eyeclip-${side}"><circle cx="${cx}" cy="${cy}" r="${r}"/></clipPath>`;
}

// c: { socket, lid, lash, closed, pupil? , irisR?, pupilR? }
export function eye(p, side, cx, cy, r, c) {
  const ir = r * (c.irisR ?? 0.9);
  const pr = r * (c.pupilR ?? 0.5);
  const f = (n) => Math.round(n * 10) / 10;
  return `
      <g class="bwm-eye bwm-eye-${side}">
        <circle class="bwm-glow" cx="${cx}" cy="${cy}" r="${f(r * 1.9)}" fill="url(#${p}halo)"/>
        <circle class="bwm-socket" cx="${cx}" cy="${cy}" r="${r}" fill="${c.socket}"/>
        <g clip-path="url(#${p}eyeclip-${side})">
          <circle class="bwm-iris" cx="${cx}" cy="${cy}" r="${f(ir)}" fill="url(#${p}iris)"/>
          <circle class="bwm-iris-rim" cx="${cx}" cy="${cy}" r="${f(ir - 3)}" fill="none" stroke="#B85F00" stroke-opacity="0.35" stroke-width="6"/>
          <path class="bwm-iris-shade" d="M${f(cx - ir)} ${cy}a${f(ir)} ${f(ir)} 0 0 1 ${f(ir * 2)} 0a${f(ir)} ${f(ir * 0.72)} 0 0 0 ${f(-ir * 2)} 0Z" fill="#7A3B00" fill-opacity="0.22"/>
          <g class="bwm-pupil">
            <ellipse cx="${cx}" cy="${f(cy + r * 0.04)}" rx="${f(pr)}" ry="${f(pr * 1.08)}" fill="${c.pupil || INK}"/>
            <circle cx="${f(cx - r * 0.26)}" cy="${f(cy - r * 0.3)}" r="${f(r * 0.2)}" fill="#FFFFFF"/>
            <circle cx="${f(cx + r * 0.24)}" cy="${f(cy + r * 0.3)}" r="${f(r * 0.09)}" fill="#FFFFFF" fill-opacity="0.85"/>
          </g>
          <g class="bwm-lid">
            <rect x="${f(cx - r - 2)}" y="${f(cy - 3 * r - 6)}" width="${f(2 * r + 4)}" height="${f(2 * r + 6)}" fill="${c.lid}"/>
            <rect x="${f(cx - r - 2)}" y="${f(cy - r - 6)}" width="${f(2 * r + 4)}" height="8" fill="${c.lash}"/>
          </g>
        </g>
        <path class="bwm-eye-closed" opacity="0" d="M${f(cx - r * 0.72)} ${f(cy + r * 0.05)}Q${cx} ${f(cy + r * 0.78)} ${f(cx + r * 0.72)} ${f(cy + r * 0.05)}" fill="none" stroke="${c.closed}" stroke-width="${f(r * 0.17)}" stroke-linecap="round"/>
      </g>`;
}

export function fxLayer(p, o) {
  // o: { cx, ringY, ringRx, ringRy, crumbs:[[x,y,r]], zx, zy, zColor, crumbColor, bangX, bangY }
  const z = (x, y, s, i) => `<g class="bwm-z bwm-z${i}"><path transform="translate(${x} ${y}) scale(${s})" d="M0 0H34L6 34H36" fill="none" stroke="var(--bwm-z-color, ${o.zColor})" stroke-width="9" stroke-linecap="round" stroke-linejoin="round"/></g>`;
  const back = `
    <g class="bwm-fx-back">
      <g class="bwm-rings" opacity="0">
        <ellipse class="bwm-ring bwm-ring1" cx="${o.cx}" cy="${o.ringY}" rx="${o.ringRx}" ry="${o.ringRy}" fill="none" stroke="${GLOW}" stroke-width="12"/>
        <ellipse class="bwm-ring bwm-ring2" cx="${o.cx}" cy="${o.ringY}" rx="${o.ringRx}" ry="${o.ringRy}" fill="none" stroke="${GLOW}" stroke-width="12"/>
      </g>
    </g>`;
  const front = `
    <g class="bwm-fx">
      <g class="bwm-crumbs" opacity="0" fill="${o.crumbColor}">
        ${o.crumbs.map(([x, y, r], i) => `<circle class="bwm-crumb bwm-crumb${i % 4}" cx="${x}" cy="${y}" r="${r}"/>`).join('')}
      </g>
      <g class="bwm-zzz" opacity="0">
        ${z(o.zx, o.zy, 1.5, 1)}${z(o.zx + 70, o.zy - 80, 1.1, 2)}${z(o.zx + 120, o.zy - 140, 0.8, 3)}
      </g>
      <g class="bwm-bang" opacity="0"><g transform="translate(${o.bangX} ${o.bangY}) rotate(${o.bangRot || 0})">
        <path d="M-52 -2L-84 -30M0 -24V-68M52 -2L84 -30" fill="none" stroke="${GLOW}" stroke-width="15" stroke-linecap="round"/>
      </g></g>
    </g>`;
  return { back, front };
}

const layers = (p, s, ground, lip, fx) => `
    <g class="bwm-ground">${ground}</g>${fx ? s.fx.back : ''}
    <g clip-path="url(#${p}holeclip)"><g class="bwm-creature"><g class="bwm-squash">${s.creature}</g></g></g>
    <g class="bwm-lip">${lip}</g>
    <g class="bwm-paws">${s.paws}</g>${fx ? s.fx.front : ''}`;

// macOS app icon: 1024 canvas, 824 tile at 100,100, rx 185.
export function iconSvg(p, s) {
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">
  <title>Burrowser</title>
  <defs>
    <clipPath id="${p}tile"><rect x="100" y="100" width="824" height="824" rx="185"/></clipPath>
    <filter id="${p}drop" x="-20%" y="-20%" width="140%" height="150%"><feDropShadow dx="0" dy="12" stdDeviation="14" flood-color="#000" flood-opacity="0.18"/></filter>
    ${s.defs}
  </defs>
  <g filter="url(#${p}drop)"><rect x="100" y="100" width="824" height="824" rx="185" fill="url(#${p}sky)"/></g>
  <g clip-path="url(#${p}tile)">
    <g class="bwm-sky">${s.sky}</g>${layers(p, s, s.groundTile, s.lip, false)}
  </g>
  <rect x="100.5" y="100.5" width="823" height="823" rx="184.5" fill="none" stroke="#000" stroke-opacity="0.06"/>
</svg>
`;
}

// Web favicon: the app icon tile without margin or drop shadow, on a 64 canvas.
export function faviconSvg(p, s) {
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64">
  <title>Burrowser</title>
  <defs>
    <clipPath id="${p}tile"><rect width="64" height="64" rx="14"/></clipPath>
    ${s.defs}
  </defs>
  <g clip-path="url(#${p}tile)">
    <g transform="scale(0.07767) translate(-100 -100)">
      <rect x="100" y="100" width="824" height="824" fill="url(#${p}sky)"/>
      <g class="bwm-sky">${s.sky}</g>${layers(p, s, s.groundTile, s.lip, false)}
    </g>
  </g>
</svg>
`;
}

// The animated character: transparent, on its own little mound. attrs go on the root element.
export function characterSvg(p, s, { viewBox, attrs = '' }) {
  const [, , w, h] = viewBox.split(' ').map(Number);
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${viewBox}" width="${w}" height="${h}" class="bw-mascot" ${attrs}>
  <defs>
    ${s.defs}
  </defs>${layers(p, s, s.groundIsland, s.lipIsland ?? s.lip, true)}
</svg>
`;
}

// The graphic mark: the same character, static, fitted to the 64 grid the old mark used.
export function markSvg(p, s) {
  const k = 62 / 804;
  const f = (n) => Math.round(n * 1000) / 1000;
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64">
  <title>Burrowser</title>
  <defs>
    ${s.defs}
  </defs>
  <g transform="translate(${f(1 - 110 * k)} ${f(9.5 - 300 * k)}) scale(${f(k)})">${layers(p, s, s.groundMark ?? s.groundIsland, s.lipIsland ?? s.lip, false)}
  </g>
</svg>
`;
}

// Monochrome silhouette on the 64 grid: eyes knocked out, a gap between the mound and the head so it
// reads at 16pt. The tray template uses viewBox 0 8 64 48 (4:3) and black; the mono mark uses the full
// square and currentColor. attention adds a solid dot top right, cut out of the art with the same gap.
export function monoSvg(sil, { viewBox = '0 8 64 48', color = '#000', attention = false, title = 'Burrowser' } = {}) {
  const [, , w, h] = viewBox.split(' ').map(Number);
  const dotCut = attention ? '<circle cx="55" cy="16.5" r="11.5" fill="#000"/>' : '';
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${viewBox}" width="${w}" height="${h}">
  <title>${title}</title>
  <defs>
    <mask id="bw-mono-cut"><rect x="0" y="0" width="64" height="64" fill="#fff"/><g fill="#000" stroke="#000" stroke-width="5" stroke-linejoin="round">${sil.shape}</g>${dotCut}</mask>
    <mask id="bw-mono-eyes"><rect x="0" y="0" width="64" height="64" fill="#fff"/><g fill="#000">${sil.holes}</g>${dotCut}</mask>
  </defs>
  <path mask="url(#bw-mono-cut)" fill="${color}" d="${sil.mound}"/>
  <g mask="url(#bw-mono-eyes)" fill="${color}">${sil.shape}</g>${attention ? `\n  <circle fill="${color}" cx="55" cy="16.5" r="7.5"/>` : ''}
</svg>
`;
}

export function fav16Svg(body) {
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="16" height="16">
  <title>Burrowser</title>
  <!-- Hand-simplified 16px variant: no gradients, features on the pixel grid -->
  <clipPath id="t"><rect width="16" height="16" rx="3.5"/></clipPath>
  <g clip-path="url(#t)">${body}
  </g>
</svg>
`;
}
