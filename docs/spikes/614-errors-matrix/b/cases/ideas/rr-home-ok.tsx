import { Welcome } from "../welcome/welcome";
export function meta() { return [{ title: "New React Router App" }]; }
export function loader() { return { value: "ok" }; }
export default function Home() { return <Welcome />; }
