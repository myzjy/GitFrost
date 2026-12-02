import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import "./i18n";
import "./styles.css";

const container = document.getElementById("root");
if (!container) {
  throw new Error("Could not find the #root mount point; index.html looks broken");
}

createRoot(container).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
