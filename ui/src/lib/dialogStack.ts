/**
 * Open dialogs, bottom to top. Every dialog listens for Escape on `document`, so with two
 * stacked (the sign-in sheet under the sign-in link confirm) one key press would close both;
 * only the topmost one may react.
 */
export interface DialogStack {
  /** Registers a dialog on top; returns its removal. */
  push(token: object): () => void
  isTop(token: object): boolean
  size(): number
}

export function createDialogStack(): DialogStack {
  const open: object[] = []
  return {
    push(token) {
      open.push(token)
      return () => {
        const i = open.lastIndexOf(token)
        if (i >= 0) open.splice(i, 1)
      }
    },
    isTop: (token) => open.length > 0 && open[open.length - 1] === token,
    size: () => open.length,
  }
}

export const dialogStack = createDialogStack()
