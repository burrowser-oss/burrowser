// Brand graphics. The mascot art comes from design/mascot (see Mascot); the mark is design/logo/mark.svg.
import markUrl from '../../../design/logo/mark.svg'
import { Mascot } from './mascot'

/** The graphic mark: the owl in its burrow, static. For the lockup and other small spots. */
export function Mark({ size = 26 }: { size?: number }) {
  return <img src={markUrl} width={size} height={size} alt="" aria-hidden="true" draggable={false} />
}

export function Lockup() {
  // the brand name stays as it is in every language
  return ( // i18n-ignore
    <span className="lockup" aria-label="Burrowser">
      <Mark size={30} />
      {/* i18n-ignore */}
      <span className="lockup__word" aria-hidden="true">burrowser</span>
    </span>
  )
}

/** The "needs you" glyph: an arch with two eyes (preview.html i-eyes). */
export function EyesGlyph({ size = 16 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" aria-hidden="true">
      <path fill="currentColor" d="M3 20v-5.5a9 9 0 0 1 18 0V20h-3.2v-4.6a5.8 5.8 0 0 0-11.6 0V20H3Z" />
      <circle fill="currentColor" cx="9.7" cy="15.2" r="1.7" />
      <circle fill="currentColor" cx="14.3" cy="15.2" r="1.7" />
    </svg>
  )
}

/** Empty states: the owl asleep in its burrow. Means "nothing is happening", not an error. */
export function SleepingBurrow({ className }: { className?: string }) {
  return <Mascot state="sleeping" className={className} />
}

/** Hero art: the owl out of its burrow, watching the pointer. */
export function MoundHero({ className }: { className?: string }) {
  return <Mascot state="peek" interactive className={className} />
}

/** Start-up screen: idling in the burrow while the app loads. */
export function SplashMark() {
  return <Mascot state="idle" />
}
