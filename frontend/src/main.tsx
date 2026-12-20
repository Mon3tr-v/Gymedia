import React from "react";
import ReactDOM from "react-dom/client";
import { BrowserRouter } from "react-router-dom";
import { Toaster } from "sonner";
import App from "./App";
import "./index.css";

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <BrowserRouter>
      <App />
      <Toaster
        position="top-center"
        richColors
        toastOptions={{
          style: {
            borderRadius: "1.25rem",
            border: "1px solid rgba(255,255,255,0.7)",
            background: "rgba(255,255,255,0.85)",
            backdropFilter: "blur(20px)",
          },
        }}
      />
    </BrowserRouter>
  </React.StrictMode>,
);
