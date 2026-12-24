// The English catalogue of the pay page: every user-visible string of the page, by key. Placeholders are {name}.
// Lataris and LTR are never translated. To change a string, change it here and in every language file
// (docs/TRANSLATING.md): the completeness test fails until all thirteen agree.
export const en = {
  "shell.skip": "Skip to content",
  "shell.app": "Payment",
  "shell.title": "Lataris payment",
  "shell.noscript": "This page needs JavaScript to show the payment.",
  "shell.loading": "Loading the payment…",
  "shell.footer": "This page is served by the shop’s own Lataris wallet service. Payments go directly to the shop.",

  "title.shop": "Payment to {shop}",
  "title.plain": "Payment",

  "net.main": "the main network",
  "net.testnet": "testnet",
  "net.regtest": "regtest",
  "net.notice": "This payment is on {network}, not on the main network.",

  "pay.amount": "Amount to pay",
  "pay.amount_order": "Amount",
  "pay.reference": "Reference",
  "pay.how": "How to pay",
  "pay.qr_label": "QR code of the payment link",
  "pay.qr_hint": "Scan the code with your wallet, or open the payment in a wallet on this device.",
  "pay.qr_none": "The payment link is too long for a QR code. Use the address and the amount.",
  "pay.address": "Address",
  "pay.copy_address": "Copy address",
  "pay.copy_amount": "Copy amount",
  "pay.open": "Open in wallet",
  "pay.copied": "Copied.",
  "pay.copy_failed": "Could not copy. Select the text and copy it by hand.",
  "pay.stale": "The code and the address are hidden until this page knows the state of the payment again.",
  "pay.show": "Show how to pay",

  "state.title": "Status",
  "state.time_left": "Time left to pay",
  "state.waiting": "Waiting for your payment.",
  "state.mempool": "Payment seen. Waiting for confirmation.",
  "state.confirming": "Payment received. Waiting for more confirmations.",
  "state.confirmations": "Confirmations: {n} of {m}.",
  "state.confirmed": "Paid.",
  "state.confirmed_late": "Payment received after the time to pay had ended. The shop decides whether to accept it.",
  "state.underpaid": "Not paid in full.",
  "state.underpaid_sums": "Received so far: {received}. Still missing: {missing}.",
  "state.rest_pay": "Pay the rest to the same address.",
  "state.rest_small": "The missing amount is too small to send: ask the shop.",
  "state.rest_ended": "The time to pay has ended: ask the shop before you pay the rest.",
  "state.overpaid": "{received} arrived, more than the amount of {amount}. Ask the shop about the difference.",
  "state.expired": "This payment request has expired. Do not pay to this address any more.",
  "state.late": "The payment arrived after the time to pay had ended. The shop decides whether to accept it.",
  "state.unknown": "This payment cannot be shown. Ask the shop.",
  "state.dropped": "A payment was seen, but it is no longer on the network. The shop has not received it.",
  "state.dropped_check": "Look in your wallet before you pay again.",

  "return.link": "Return to the shop",

  "err.not_found": "This payment page does not exist or is no longer available.",
  "err.retry": "This page cannot check the payment right now. Trying again. If you have already paid, do not pay again.",
  "err.retry_first": "The payment cannot be loaded right now. Trying again.",
} as const;

export type PayKey = keyof typeof en;
