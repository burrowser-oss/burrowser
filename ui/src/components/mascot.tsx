import { useId, useRef, type CSSProperties, type PointerEvent } from 'react'
import art from '../../../design/mascot/mascot.svg?raw'
import '../../../design/mascot/mascot.css'

/** What the mascot is doing. Maps onto the app's own states: working, needs you, nothing going on. */
export type MascotState = 'tucked' | 'idle' | 'peek' | 'needs' | 'working' | 'sleeping'

// design/mascot/build.mjs writes one <svg> with its geometry variables in a style attribute and
// every id prefixed "m0-". Split it once into root attributes and inner markup.
const viewBox = /viewBox="([^"]+)"/.exec(art)![1]
const vars = Object.fromEntries(
  /style="([^"]+)"/
    .exec(art)![1]
    .split(';')
    .map((pair) => {
      const at = pair.indexOf(':')
      return [pair.slice(0, at), pair.slice(at + 1)]
    }),
) as CSSProperties
const inner = art.slice(art.indexOf('>', art.indexOf('<svg')) + 1, art.lastIndexOf('</svg>'))

const clamp = (v: number) => Math.max(-1, Math.min(1, v))

/**
 * The burrowing owl. One inline SVG; design/mascot/mascot.css moves it by data-state.
 * - bare: no mound, so it can peek over the edge of whatever it sits on
 * - still: no loops, for small or repeated instances (the state pose still shows)
 * - interactive: the eyes follow the pointer, a click makes it squash and smile
 * Size it with CSS width on className; the height follows.
 */
export function Mascot({
  state = 'idle',
  bare,
  still,
  interactive,
  className,
}: {
  state?: MascotState
  bare?: boolean
  still?: boolean
  interactive?: boolean
  className?: string
}) {
  const id = useId().replace(/[^a-zA-Z0-9]/g, '')
  const ref = useRef<SVGSVGElement>(null)
  const classes = ['bw-mascot', bare && 'is-bare', still && 'is-still', className].filter(Boolean).join(' ')

  const move = (e: PointerEvent<SVGSVGElement>) => {
    const svg = ref.current
    if (!svg) return
    const r = svg.getBoundingClientRect()
    svg.classList.add('is-tracking', 'is-hover')
    svg.style.setProperty('--m-px', `${(clamp((e.clientX - r.left - r.width / 2) / (r.width / 2)) * 15).toFixed(1)}px`)
    svg.style.setProperty('--m-py', `${(clamp((e.clientY - r.top - r.height / 2) / (r.height / 2)) * 11).toFixed(1)}px`)
  }
  const leave = () => {
    const svg = ref.current
    if (!svg) return
    svg.classList.remove('is-tracking', 'is-hover')
    svg.style.removeProperty('--m-px')
    svg.style.removeProperty('--m-py')
  }
  const poke = () => {
    const svg = ref.current
    if (!svg) return
    svg.classList.remove('is-poke')
    void svg.getBoundingClientRect()
    svg.classList.add('is-poke')
    window.setTimeout(() => svg.classList.remove('is-poke'), 560)
  }

  return (
    <svg
      ref={ref}
      className={classes}
      data-state={state}
      viewBox={viewBox}
      style={vars}
      aria-hidden="true"
      focusable="false"
      onPointerMove={interactive ? move : undefined}
      onPointerLeave={interactive ? leave : undefined}
      onClick={interactive ? poke : undefined}
      // the art is generated at build time from design/mascot, never from user input
      dangerouslySetInnerHTML={{ __html: inner.replaceAll('m0-', `m${id}-`) }}
    />
  )
}
