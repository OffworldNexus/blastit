import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { throw new Error("boom in React Router loader (relay test)"); }
export default function Home() { return <Welcome />; }
