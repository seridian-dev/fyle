import type { NextConfig } from "next";

// Served from https://seridian-dev.github.io/fyle/, so every asset lives under /fyle.
const nextConfig: NextConfig = {
  output: "export",
  basePath: "/fyle",
  assetPrefix: "/fyle",
  images: { unoptimized: true },
  trailingSlash: true,
};

export default nextConfig;
