import type { Metadata, Viewport } from "next";
import "./globals.css";
import { DESCRIPTION, PITCH, SITE_URL } from "./site";

const title = "Fyle: open-source file manager for Linux, macOS and Windows";
const image = "/fyle/social-preview.png";

export const metadata: Metadata = {
  metadataBase: new URL(SITE_URL + "/"),
  title,
  description: DESCRIPTION,
  alternates: { canonical: SITE_URL + "/" },
  keywords: ["file manager", "open source", "Rust", "Linux", "macOS", "Windows"],
  authors: [{ name: "Seridian", url: "https://seridian.dev" }],
  openGraph: {
    type: "website",
    url: SITE_URL + "/",
    siteName: "Fyle",
    title: `Fyle: ${PITCH}`,
    description: DESCRIPTION,
    images: [{ url: image, width: 1280, height: 640, alt: "Fyle file manager window beside the Fyle name" }],
  },
  twitter: {
    card: "summary_large_image",
    title: `Fyle: ${PITCH}`,
    description: DESCRIPTION,
    images: [image],
  },
};

export const viewport: Viewport = { themeColor: "#081525" };

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en">
      <body>{children}</body>
    </html>
  );
}
