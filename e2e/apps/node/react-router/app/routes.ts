import { type RouteConfig, index, route } from "@react-router/dev/routes";

// The scaffold's home page, plus the two resource routes the dev legs POST to and
// stream from. `e2e_node_dev.rs` copies this directory over the scaffold's `app/`.
export default [
  index("routes/home.tsx"),
  route("echo", "routes/echo.ts"),
  route("big", "routes/big.ts"),
] satisfies RouteConfig;
