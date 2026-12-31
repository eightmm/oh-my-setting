// Ephemeral, per-Pi Web Push. No message payload, stored credentials, or arbitrary webhook URLs.
import { generateKeyPairSync, sign } from "node:crypto";

const origins = new Set(["https://fcm.googleapis.com", "https://updates.push.services.mozilla.com", "https://web.push.apple.com"]);
const encode = (value: object) => Buffer.from(JSON.stringify(value)).toString("base64url");

export function webPush() {
	const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
	const { x, y } = publicKey.export({ format: "jwk" });
	const key = Buffer.concat([Buffer.from([4]), Buffer.from(x!, "base64url"), Buffer.from(y!, "base64url")]).toString("base64url");
	const devices = new Map<string, number>();
	let last = -Infinity;
	let failed = false;
	const prune = () => { for (const [url, until] of devices) if (until <= Date.now()) devices.delete(url); };
	return {
		configure(endpoint: unknown, enable: unknown) {
			prune();
			if (typeof endpoint === "string") {
				if (!/^https:\/\/[a-z0-9.]+\/[A-Za-z0-9_:/=.-]{1,1800}$/.test(endpoint)) throw Error("Invalid push endpoint");
				const url = new URL(endpoint);
				if (!origins.has(url.origin) || url.href !== endpoint) throw Error("Unsupported push service");
				if (enable === true) {
					if (devices.size >= 4 && !devices.has(endpoint)) throw Error("Four devices already subscribed");
					devices.set(endpoint, Date.now() + 8 * 3600000);
				} else if (enable === false) devices.delete(endpoint);
			}
			return { v: 1, key, failed, active: typeof endpoint === "string" && devices.has(endpoint) };
		},
		async notify() {
			prune();
			if (!devices.size || performance.now() - last < 30000) return;
			last = performance.now();
			failed = false;
			await Promise.all(Array.from(devices.keys(), async (endpoint) => {
				try {
					const claims = { aud: new URL(endpoint).origin, exp: Math.floor(Date.now()/1000) + 300, sub: "https://github.com/eightmm/oh-my-setting" };
					const token = `${encode({ typ: "JWT", alg: "ES256" })}.${encode(claims)}`;
					const signature = sign("sha256", Buffer.from(token), { key: privateKey, dsaEncoding: "ieee-p1363" }).toString("base64url");
					const reply = await fetch(endpoint, { method: "POST", redirect: "error", signal: AbortSignal.timeout(8000),
						headers: { TTL: "300", Authorization: `vapid t=${token}.${signature}, k=${key}` } });
					await reply.body?.cancel();
					if (!reply.ok) failed = true;
					if (reply.status === 404 || reply.status === 410) devices.delete(endpoint);
				} catch { failed = true; }
			}));
		},
	};
}
