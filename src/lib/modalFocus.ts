/** Keep keyboard navigation inside the active dialog and return to its opener on close. */
export function modalFocus(dialog: HTMLElement) {
  const opener = document.activeElement;
  dialog.focus({ preventScroll: true });

  function trapTab(event: KeyboardEvent) {
    if (event.key !== 'Tab') return;
    const controls = Array.from(dialog.querySelectorAll<HTMLElement>(
      'button:enabled, input:enabled, select:enabled, textarea:enabled, a[href], [tabindex="0"]'
    )).filter(element => element.tabIndex >= 0 && element.getClientRects().length > 0);
    const first = controls[0] ?? dialog;
    const last = controls.at(-1) ?? dialog;
    if (event.shiftKey && (document.activeElement === first || document.activeElement === dialog)) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  }

  dialog.addEventListener('keydown', trapTab);
  return {
    destroy() {
      dialog.removeEventListener('keydown', trapTab);
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus({ preventScroll: true });
    }
  };
}
