import { tax } from "../features/checkout/tax";
export function formatPrice(n: number) { return `${n + tax}`; }
