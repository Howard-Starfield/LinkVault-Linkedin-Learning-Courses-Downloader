import React from "react";
import ReactDOM from "react-dom/client";
import { Toaster } from "sonner";
import "./index.css";

const App = React.lazy(() => import("./App"));
const WebLibrary = React.lazy(() => import("./components/library/LibraryHome"));
const localPreview = ["localhost", "127.0.0.1", "[::1]"].includes(location.hostname)
  && new URLSearchParams(location.search).has("preview");
const desktop = "__TAURI_INTERNALS__" in window || localPreview;

document.addEventListener("contextmenu", (event) => {
  const target = event.target;
  if (
    target instanceof HTMLInputElement ||
    target instanceof HTMLTextAreaElement ||
    (target instanceof HTMLElement && target.isContentEditable)
  ) {
    return;
  }
  event.preventDefault();
});

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <React.Suspense fallback={null}>
      {desktop ? <App /> : <main className="library-web"><WebLibrary/></main>}
    </React.Suspense>
    <Toaster
      theme="dark"
      visibleToasts={5}
      position="bottom-left"
      offset={20}
      className="lv-toaster"
      toastOptions={{
        classNames: {
          toast: "lv-toast",
          title: "lv-toast-title",
          description: "lv-toast-description",
          success: "lv-toast-success",
          error: "lv-toast-error",
          warning: "lv-toast-warning",
          info: "lv-toast-info",
          closeButton: "lv-toast-close",
          actionButton: "lv-toast-action"
        }
      }}
    />
  </React.StrictMode>
);
