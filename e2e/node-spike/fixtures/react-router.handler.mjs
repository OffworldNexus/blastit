// SPIKE (ADR-0018 S0), not shipped: the React Router snippet exactly as
// docs/frameworks/node/index.md ("The handler") writes it. run.py copies it to
// fixtures/react-router/server/handler.mjs after the official scaffold and build.
import { createRequestListener } from "@react-router/node";
import * as build from "../build/server/index.js";
export const handler = createRequestListener({ build });
