// Bombadil exploration of the OneUptime Modal deployment (see README.md).
// The Rust binary serves JSON APIs (the dashboard frontend is a separate
// TS app), so this fuzzes the served surface: status endpoints and API
// paths, checking for unhandled rejections. noHttpErrorCodes is NOT
// asserted: intentional 401/404 JSON responses are part of the API.
import { weighted } from "@antithesishq/bombadil/browser";
import { registerCustomAction, actions } from "@antithesishq/bombadil/browser";
import { clicks, inputs, scroll } from "@antithesishq/bombadil/browser/defaults/actions";

export { noUnhandledPromiseRejections } from "@antithesishq/bombadil/browser/defaults/properties";

const goTo = registerCustomAction(
  "goTo",
  async (_document, window, path: string) => {
    window.location.assign(path);
  },
);

const pathActions = actions(() => [
  goTo("/status"),
  goTo("/status/ready"),
  goTo("/api/admin/health"),
  goTo("/"),
]);

export const explore = weighted([
  [100, clicks],
  [30, inputs],
  [40, pathActions],
  [10, scroll],
]);
