import { TopBar } from "../components/Shell";
import { KeysTab } from "./AuthPage";

export default function KeysView() {
  return (
    <>
      <TopBar title="API Keys" crumb="Security" />
      <div className="page">
        <div className="page-pad">
          <KeysTab />
        </div>
      </div>
    </>
  );
}
