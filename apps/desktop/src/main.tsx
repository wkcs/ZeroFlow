import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@xyflow/react/dist/style.css";
import "./styles/tokens.css";
import "./styles/base.css";
import "./styles/primitives.css";
import "./styles/layout.css";
import "./styles/brand-icons.css";
import "./styles/remote.css";
import "./styles/assistants.css";
import "./styles/xyflow.css";
import "./styles/review-ask.css";
import "./styles/worktree-ops.css";
import "./styles/studio-inspector.css";
import "./styles/runtime-v3.css";
import "./styles/runtime-v3-controls.css";
import { I18nProvider } from "./i18n";
import { syncDocumentOSDataset } from "./platform";
import { ThemeProvider } from "./theme/ThemeProvider";
import { App } from "./App";

syncDocumentOSDataset();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <I18nProvider>
      <ThemeProvider>
        <App />
      </ThemeProvider>
    </I18nProvider>
  </StrictMode>
);
