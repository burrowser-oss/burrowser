// The Burrowser mascot: a small burrowing owl. White face, slate-blue speckled crown, feather tufts,
// wing tips over the rim of the burrow, amber eyes. Drawn on a 1024 canvas; every part is a named group
// (see lib.mjs for the layer contract) so mascot.css can move it.
import { eye, eyeDefs, fxLayer, INK } from './lib.mjs';

// Motion constants in canvas units; build.mjs writes them onto the SVG root as CSS variables.
export const motion = { low: 130, hidden: 640, work: 120, lid: 166, earL: '340px 400px', earR: '684px 400px', origin: '512px 820px', bang: '512px 262px', spread: 30, perk: '8deg', droop: '-16deg' };
// Crop for the standalone character (x y width height).
export const viewBox = '96 170 832 730';

const HOLE = { cx: 512, cy: 716, rx: 328, ry: 104 };
const BODY = 'M512 300C650 300 756 384 770 520C778 610 772 700 752 780C732 860 640 900 512 900C384 900 292 860 272 780C252 700 246 610 254 520C268 384 374 300 512 300Z';
const FACE = 'M512 446C540 404 584 388 630 396C706 410 752 476 744 556C738 618 700 672 640 690C596 702 548 694 512 668C476 694 428 702 384 690C324 672 286 618 280 556C272 476 318 410 394 396C440 388 484 404 512 446Z';

export function scene(p) {
  const defs = `
    <linearGradient id="${p}sky" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#3D95F2"/><stop offset="0.55" stop-color="#8ECBFC"/><stop offset="1" stop-color="#DDF0FF"/></linearGradient>
    <radialGradient id="${p}sun" cx="0.22" cy="0.12" r="0.7"><stop offset="0" stop-color="#FFFFFF" stop-opacity="0.38"/><stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/></radialGradient>
    <linearGradient id="${p}hill" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#3FA6F5"/><stop offset="0.5" stop-color="#2385E4"/><stop offset="1" stop-color="#1668C9"/></linearGradient>
    <linearGradient id="${p}island" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#63BBFF"/><stop offset="0.55" stop-color="#2E9BF0"/><stop offset="1" stop-color="#1C7CD8"/></linearGradient>
    <linearGradient id="${p}wall" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#16356E"/><stop offset="1" stop-color="#0B0F17"/></linearGradient>
    <linearGradient id="${p}pit" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#020305"/><stop offset="1" stop-color="#0F1626"/></linearGradient>
    <linearGradient id="${p}crown" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#6E8FCB"/><stop offset="0.5" stop-color="#4A68A6"/><stop offset="1" stop-color="#2F4478"/></linearGradient>
    <radialGradient id="${p}crownlight" cx="0.38" cy="0.12" r="0.55"><stop offset="0" stop-color="#C9DCFF" stop-opacity="0.6"/><stop offset="1" stop-color="#C9DCFF" stop-opacity="0"/></radialGradient>
    <linearGradient id="${p}rim" gradientUnits="userSpaceOnUse" x1="0" y1="300" x2="0" y2="600"><stop offset="0" stop-color="#E6F1FF" stop-opacity="0.9"/><stop offset="1" stop-color="#E6F1FF" stop-opacity="0"/></linearGradient>
    <linearGradient id="${p}face" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#FFFFFF"/><stop offset="1" stop-color="#DCE9F8"/></linearGradient>
    <linearGradient id="${p}belly" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#FFFFFF"/><stop offset="1" stop-color="#C9DCF4"/></linearGradient>
    <linearGradient id="${p}wing" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#5F80BE"/><stop offset="1" stop-color="#34497F"/></linearGradient>
    <linearGradient id="${p}beak" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#3A4766"/><stop offset="1" stop-color="#141A2A"/></linearGradient>
    <radialGradient id="${p}iris" cx="0.42" cy="0.36" r="0.7"><stop offset="0" stop-color="#FFE9A6"/><stop offset="0.45" stop-color="#FFC03D"/><stop offset="1" stop-color="#F58A00"/></radialGradient>
    <radialGradient id="${p}halo" cx="0.5" cy="0.5" r="0.5"><stop offset="0.5" stop-color="#FFB224" stop-opacity="0.42"/><stop offset="0.72" stop-color="#FFB224" stop-opacity="0.1"/><stop offset="1" stop-color="#FFB224" stop-opacity="0"/></radialGradient>
    <radialGradient id="${p}blush" cx="0.5" cy="0.5" r="0.5"><stop offset="0" stop-color="#FF8FA3" stop-opacity="0.55"/><stop offset="1" stop-color="#FF8FA3" stop-opacity="0"/></radialGradient>
    <filter id="${p}soft" x="-30%" y="-30%" width="160%" height="160%"><feGaussianBlur stdDeviation="12"/></filter>
    <clipPath id="${p}holeclip"><path d="M-200 -400H1224V${HOLE.cy}H${HOLE.cx + HOLE.rx}A${HOLE.rx} ${HOLE.ry} 0 0 1 ${HOLE.cx - HOLE.rx} ${HOLE.cy}H-200Z"/></clipPath>
    <clipPath id="${p}bodyclip"><path d="${BODY}"/></clipPath>
    <clipPath id="${p}faceclip"><path d="${FACE}"/></clipPath>
    ${eyeDefs(p, 'l', 404, 546, 80)}${eyeDefs(p, 'r', 620, 546, 80)}`;

  const hole = (rim) => `
      <ellipse cx="512" cy="724" rx="354" ry="122" fill="${rim}"/>
      <ellipse cx="512" cy="716" rx="328" ry="104" fill="url(#${p}wall)"/>
      <ellipse cx="512" cy="732" rx="312" ry="90" fill="url(#${p}pit)"/>`;

  const sky = `
      <rect x="100" y="100" width="824" height="824" fill="url(#${p}sun)"/>
      <path fill="#FFFFFF" fill-opacity="0.6" d="M150 318a26 26 0 0 1 50 -8a36 36 0 0 1 68 10a24 24 0 0 1 6 47H160a25 25 0 0 1 -10 -49Z"/>
      <path fill="#FFFFFF" fill-opacity="0.45" d="M762 232a18 18 0 0 1 35 -5a25 25 0 0 1 47 7a16 16 0 0 1 4 32H770a17 17 0 0 1 -8 -34Z"/>`;

  const groundTile = `
      <path fill="url(#${p}hill)" d="M40 1010V900C40 706 250 588 512 588S984 706 984 900V1010Z"/>
      <path fill="#FFFFFF" fill-opacity="0.3" d="M150 760C210 660 350 600 512 600S814 660 874 760C800 680 670 628 512 628S224 680 150 760Z"/>
      <ellipse cx="512" cy="770" rx="370" ry="120" fill="#0B3F93" fill-opacity="0.35" filter="url(#${p}soft)"/>
      ${hole('#8FD0FF')}
      <g fill="#1668C9"><ellipse cx="196" cy="822" rx="20" ry="10"/><ellipse cx="842" cy="830" rx="16" ry="9"/><ellipse cx="610" cy="872" rx="13" ry="6"/></g>
      <g fill="#7CC8FF"><ellipse cx="193" cy="818" rx="13" ry="5"/><ellipse cx="839" cy="826" rx="10" ry="4"/><ellipse cx="608" cy="869" rx="8" ry="3"/></g>`;

  const groundIsland = `
      <ellipse cx="512" cy="852" rx="400" ry="60" fill="#0B0F17" fill-opacity="0.14" filter="url(#${p}soft)"/>
      <path fill="url(#${p}island)" d="M110 792C110 676 292 600 512 600S914 676 914 792C914 846 748 884 512 884S110 846 110 792Z"/>
      <path fill="#FFFFFF" fill-opacity="0.35" d="M168 742C228 656 356 612 512 612S796 656 856 742C790 678 664 636 512 636S234 678 168 742Z"/>
      ${hole('#A9DAFF')}
      <g fill="#1C7CD8"><ellipse cx="190" cy="800" rx="20" ry="10"/><ellipse cx="846" cy="806" rx="16" ry="9"/><ellipse cx="640" cy="858" rx="13" ry="6"/></g>
      <g fill="#8FD0FF"><ellipse cx="187" cy="796" rx="13" ry="5"/><ellipse cx="843" cy="802" rx="10" ry="4"/></g>`;

  const tuft = (side) => {
    const m = side === 'l' ? '' : ' transform="translate(1024 0) scale(-1 1)"';
    return `
        <g class="bwm-ear bwm-ear-${side}"><g${m}>
          <path fill="url(#${p}crown)" d="M350 372C316 330 268 306 214 304C224 330 240 350 262 364C240 366 222 374 208 388C240 410 280 420 318 414Z"/>
          <path fill="none" stroke="#DCE9FF" stroke-opacity="0.75" stroke-width="7" stroke-linecap="round" d="M330 352C302 326 268 312 230 310"/>
        </g></g>`;
  };

  const spots = [[512, 344, 15, 10], [452, 360, 12, 8], [572, 360, 12, 8], [398, 350, 9, 6], [626, 350, 9, 6], [482, 392, 9, 6], [542, 392, 9, 6], [512, 420, 7, 5], [340, 420, 8, 6], [684, 420, 8, 6]];

  const creature = `
        <g class="bwm-ears">${tuft('l')}${tuft('r')}</g>
        <g class="bwm-body">
          <path fill="url(#${p}crown)" d="${BODY}"/>
          <path fill="url(#${p}crownlight)" d="${BODY}"/>
          <g clip-path="url(#${p}bodyclip)">
            <path fill="none" stroke="url(#${p}rim)" stroke-width="16" d="${BODY}"/>
            <path class="bwm-belly" fill="url(#${p}belly)" d="M512 668C590 700 664 700 706 660C730 720 720 800 700 860C660 900 364 900 324 860C304 800 294 720 318 660C360 700 434 700 512 668Z"/>
            <g fill="none" stroke="#5F80BE" stroke-width="9" stroke-linecap="round" stroke-linejoin="round">
              <path d="M450 752l16 14l16 -14"/><path d="M542 752l16 14l16 -14"/><path d="M496 788l16 14l16 -14"/><path d="M388 768l14 12l14 -12"/><path d="M608 768l14 12l14 -12"/>
            </g>
            <ellipse cx="512" cy="940" rx="330" ry="130" fill="#0B1B3D" fill-opacity="0.5" filter="url(#${p}soft)"/>
          </g>
          <g class="bwm-spots" fill="#FFFFFF" fill-opacity="0.92">${spots.map(([x, y, rx, ry]) => `<ellipse cx="${x}" cy="${y}" rx="${rx}" ry="${ry}"/>`).join('')}</g>
        </g>
        <g class="bwm-face">
          <path fill="#243864" fill-opacity="0.45" d="${FACE}" transform="translate(0 10)"/>
          <path fill="url(#${p}face)" d="${FACE}"/>
          <g clip-path="url(#${p}faceclip)">
            <path fill="#B9CFEA" fill-opacity="0.7" d="M280 556C286 480 330 420 394 404C440 394 484 410 512 456C540 410 584 394 630 404C694 420 738 480 744 556C722 470 676 424 622 420C576 418 536 446 512 492C488 446 448 418 402 420C348 424 302 470 280 556Z"/>
            <ellipse cx="316" cy="640" rx="56" ry="36" fill="url(#${p}blush)"/>
            <ellipse cx="708" cy="640" rx="56" ry="36" fill="url(#${p}blush)"/>
          </g>
          <g class="bwm-brows" fill="#2F4478">
            <path class="bwm-brow bwm-brow-l" d="M310 452C338 424 388 416 440 438C392 434 350 440 318 468Z"/>
            <path class="bwm-brow bwm-brow-r" d="M714 452C686 424 636 416 584 438C632 434 674 440 706 468Z"/>
          </g>
          <g class="bwm-muzzle">
            <path class="bwm-nose" fill="url(#${p}beak)" d="M478 604C478 590 494 582 512 582S546 590 546 604C546 640 528 668 512 680C496 668 478 640 478 604Z"/>
            <path fill="#FFFFFF" fill-opacity="0.45" d="M490 602C492 594 502 590 512 590C502 598 498 614 500 634C492 624 488 612 490 602Z"/>
          </g>
          <g class="bwm-eyes">
            ${eye(p, 'l', 404, 546, 80, { irisR: 0.93, pupilR: 0.52, socket: '#141A2A', lid: '#DCE9F8', lash: '#2F4478', closed: '#2F4478' })}
            ${eye(p, 'r', 620, 546, 80, { irisR: 0.93, pupilR: 0.52, socket: '#141A2A', lid: '#DCE9F8', lash: '#2F4478', closed: '#2F4478' })}
          </g>
        </g>`;

  const wing = (side, x, y) => {
    const m = side === 'l' ? `translate(${x} ${y})` : `translate(${x} ${y}) scale(-1 1)`;
    return `
      <g class="bwm-paw bwm-paw-${side}"><g transform="${m}">
        <ellipse cx="-6" cy="34" rx="84" ry="20" fill="#0B3F93" fill-opacity="0.4" filter="url(#${p}soft)"/>
        <path fill="url(#${p}wing)" d="M-58 -70C-90 -30 -96 8 -84 36C-70 44 -56 38 -50 24C-44 42 -24 48 -10 34C-2 50 22 50 32 32C44 42 62 36 66 18C70 -10 60 -44 40 -70Z"/>
        <path fill="none" stroke="#DCE9FF" stroke-opacity="0.6" stroke-width="6" stroke-linecap="round" d="M-62 -54C-78 -30 -84 -6 -80 14"/>
        <g fill="none" stroke="#243864" stroke-opacity="0.6" stroke-width="5" stroke-linecap="round"><path d="M-50 22C-50 6 -46 -12 -38 -28"/><path d="M-10 32C-10 14 -6 -6 0 -22"/><path d="M32 30C34 12 34 -6 32 -22"/></g>
      </g></g>`;
  };
  const paws = `${wing('l', 306, 774)}${wing('r', 718, 774)}`;

  const arc = `d="M${HOLE.cx - HOLE.rx} ${HOLE.cy}A${HOLE.rx} ${HOLE.ry} 0 0 0 ${HOLE.cx + HOLE.rx} ${HOLE.cy}"`;
  const lip = `<path fill="none" stroke="#A9DAFF" stroke-opacity="0.95" stroke-width="6" ${arc}/>`;
  const lipIsland = `<path fill="none" stroke="#BFE2FF" stroke-opacity="0.9" stroke-width="6" ${arc}/>`;

  const fx = fxLayer(p, {
    cx: 512, ringY: 722, ringRx: 356, ringRy: 124,
    crumbs: [[250, 700, 14], [300, 690, 9], [760, 700, 13], [716, 688, 8], [220, 720, 8], [800, 716, 9]],
    crumbColor: '#7CC8FF', zx: 770, zy: 400, zColor: '#9AA5B5', bangX: 512, bangY: 262, bangRot: 0,
  });

  // The mark drops the soft ground shadow: it sits inline next to text.
  const groundMark = groundIsland.split('\n').filter((l) => !l.includes('fill-opacity="0.14"')).join('\n');
  return { defs, sky, groundTile, groundIsland, groundMark, creature, paws, lip, lipIsland, fx, ink: INK };
}

// Monochrome silhouette on the 64 grid (tray template, mono mark): tufts and head, eyes and beak knocked out.
export const silhouette = {
  shape: '<path d="M20 22L5 13L9 27Z"/><path d="M44 22L59 13L55 27Z"/><path d="M14 56V32C14 21 21 14.5 32 14.5S50 21 50 32V56Z"/>',
  holes: '<circle cx="24" cy="31" r="6"/><circle cx="40" cy="31" r="6"/><path d="M30 39.5H34L32 44.5Z"/>',
  mound: 'M1 54C1 44 12 39 32 39S63 44 63 54Z',
};

// Hand-simplified 16px favicon body: flat colors, features on the pixel grid.
export const fav16 = `
    <rect width="16" height="16" fill="#7CC2FA"/>
    <path fill="#1F7FE0" d="M0 16v-3C0 10.8 3.6 9.5 8 9.5s8 1.3 8 3.5V16Z"/>
    <ellipse fill="#0B0F17" cx="8" cy="12.5" rx="6.2" ry="2.1"/>
    <path fill="#3F5E9A" d="M4.2 6.2L1.2 4.2L2.6 7.8ZM11.8 6.2L14.8 4.2L13.4 7.8Z"/>
    <path fill="#3F5E9A" d="M3 12.6V8.4C3 5.4 5 3.6 8 3.6s5 1.8 5 4.8v4.2c0 1.1-2.2 2-5 2s-5-.9-5-2Z"/>
    <path fill="#FFFFFF" d="M8 6.4c.6-.8 1.6-1.1 2.6-.9c1.5.3 2.4 1.7 2.2 3.3c-.2 1.7-1 3.6-4.8 3.6s-4.6-1.9-4.8-3.6c-.2-1.6.7-3 2.2-3.3c1-.2 2 .1 2.6.9Z"/>
    <circle fill="#FFB224" cx="5.6" cy="8.4" r="1.6"/><circle fill="#FFB224" cx="10.4" cy="8.4" r="1.6"/>
    <rect fill="#0B0F17" x="5.1" y="7.9" width="1" height="1"/><rect fill="#0B0F17" x="9.9" y="7.9" width="1" height="1"/>
    <path fill="#1B2333" d="M7.3 10.3h1.4L8 11.8Z"/>`;
