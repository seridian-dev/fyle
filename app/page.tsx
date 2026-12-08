import { Download, FolderSearch, Eye, ShieldCheck, Archive, SquareTerminal, Github, Scale } from "lucide-react";
import { DESCRIPTION, PITCH, RELEASES, REPO, SERIDIAN, SITE_URL } from "./site";

const features = [
  { Icon: FolderSearch, title: "Find fast", text: "Fuzzy Jump and filter lenses. No background index." },
  { Icon: Eye, title: "Peek and edit", text: "Preview text and images, or edit source with syntax colors." },
  { Icon: ShieldCheck, title: "Safe by default", text: "Deletes go to Trash. Copies never overwrite." },
  { Icon: Archive, title: "Archives", text: "Create ZIP and 7z. Extract ZIP, 7z, RAR and TAR safely." },
  { Icon: SquareTerminal, title: "Built for developers", text: "Tabs, Git review and a diagnostics CLI." },
];

const jsonLd = {
  "@context": "https://schema.org",
  "@type": "SoftwareApplication",
  name: "Fyle",
  description: DESCRIPTION,
  applicationCategory: "UtilitiesApplication",
  operatingSystem: "Linux, macOS, Windows",
  license: "https://opensource.org/licenses/MIT",
  url: SITE_URL + "/",
  downloadUrl: RELEASES,
  image: `${SITE_URL}/social-preview.png`,
  sameAs: [REPO],
  offers: { "@type": "Offer", price: "0", priceCurrency: "USD" },
  author: { "@type": "Organization", name: "Seridian", url: "https://seridian.dev" },
  publisher: { "@type": "Organization", name: "Seridian", url: "https://seridian.dev" },
};

export default function Home() {
  return (
    <>
      <script type="application/ld+json" dangerouslySetInnerHTML={{ __html: JSON.stringify(jsonLd) }} />
      <main>
        <section className="hero">
          <img className="mark" src="/fyle/icon.svg" alt="" width={88} height={88} />
          <h1>Fyle</h1>
          <p className="pitch">{PITCH}</p>
          <p className="sub">Free file manager for Linux, macOS and Windows. No account, no cloud.</p>
          <a className="btn" href={RELEASES}>
            <Download aria-hidden size={20} /> Download the latest release
          </a>
          <img
            className="shot"
            src="/fyle/fyle-window.jpg"
            alt="Fyle window listing a project folder with quick access, lenses and tabs"
            width={1100}
            height={825}
            fetchPriority="high"
          />
        </section>

        <section aria-labelledby="features">
          <h2 id="features">Features</h2>
          <ul className="grid">
            {features.map(({ Icon, title, text }) => (
              <li key={title}>
                <Icon aria-hidden size={24} />
                <h3>{title}</h3>
                <p>{text}</p>
              </li>
            ))}
          </ul>
        </section>

        <section aria-labelledby="install">
          <h2 id="install">Install</h2>
          <p>
            Grab a build from the <a href={RELEASES}>latest release</a>, or build from source:
          </p>
          <pre tabIndex={0}>
            <code>{`git clone ${REPO} && cd fyle
cargo build --release
./install.sh`}</code>
          </pre>
        </section>

        <section aria-labelledby="more">
          <h2 id="more">More from Seridian</h2>
          <p>
            Fyle is part of <a href={SERIDIAN}>Seridian</a>, a privacy-focused suite of apps and an
            alternative to Google, Microsoft and Apple, with no data selling.
          </p>
        </section>
      </main>

      <footer>
        <a href={REPO}>
          <Github aria-hidden size={16} /> Fyle on GitHub
        </a>
        <a href={`${REPO}/blob/main/LICENSE`}>
          <Scale aria-hidden size={16} /> MIT license
        </a>
        <span>
          Made by <a href={SERIDIAN}>Seridian</a>
        </span>
      </footer>
    </>
  );
}
