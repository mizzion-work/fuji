import { Download } from "./pages/Download";
import { Home } from "./pages/Home";
import { NotFound } from "./pages/NotFound";

export type Page = "home" | "download" | "notFound";

export function App({ page }: { page: Page }) {
  if (page === "download") return <Download />;
  if (page === "notFound") return <NotFound />;
  return <Home />;
}
