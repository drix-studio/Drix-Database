import { BrowserRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import * as RTooltip from "@radix-ui/react-tooltip";
import { AuthProvider, useAuth } from "./auth/AuthContext";
import { LoginPage } from "./auth/LoginPage";
import { Shell } from "./components/Shell";
import { ToastProvider } from "./components/Toast";
import { Spinner } from "./components/ui";
import { WorkspaceProvider } from "./workspace/workspace";

const queryClient = new QueryClient({
  defaultOptions: { queries: { retry: 1, refetchOnWindowFocus: false } },
});

function Root() {
  const { user, ready, database } = useAuth();
  if (!ready) {
    return (
      <div className="empty" style={{ height: "100%" }}>
        <Spinner />
      </div>
    );
  }
  if (!user) return <LoginPage />;
  return (
    <WorkspaceProvider key={database} database={database}>
      <Shell />
    </WorkspaceProvider>
  );
}

export function App() {
  return (
    <QueryClientProvider client={queryClient}>
      <RTooltip.Provider>
        <ToastProvider>
          <AuthProvider>
            <BrowserRouter>
              <Root />
            </BrowserRouter>
          </AuthProvider>
        </ToastProvider>
      </RTooltip.Provider>
    </QueryClientProvider>
  );
}
