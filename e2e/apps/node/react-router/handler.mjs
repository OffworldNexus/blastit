// The React Router handler, exactly as docs/frameworks/node/index.md writes it. The
// e2e test copies it into the official scaffold's `server/` after `npm run build`.
import { createRequestListener } from "@react-router/node";
import * as build from "../build/server/index.js";
export const handler = createRequestListener({ build });
