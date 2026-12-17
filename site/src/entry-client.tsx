import { StrictMode } from "react";
import { createRoot, hydrateRoot } from "react-dom/client";
import { App, type Page } from "./App";
import "./styles.css";

const root = document.getElementById("root")!;
const page = (root.dataset.page ?? "home") as Page;
const app = (
  <StrictMode>
    <App page={page} />
  </StrictMode>
);

// Built pages arrive prerendered; the dev server sends an empty shell.
if (root.firstElementChild) hydrateRoot(root, app);
else createRoot(root).render(app);
