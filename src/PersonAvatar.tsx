import type { Person } from "./api";

// The tint belongs to the person across views and survives a rename.
export function PersonAvatar({
	person,
	className = "",
}: {
	person: Person;
	className?: string;
}) {
	let tint = 0;
	for (const ch of person.id) tint = (31 * tint + ch.charCodeAt(0)) % 4;
	return (
		<span
			className={`person-avatar ${className}`}
			data-tint={tint}
			aria-hidden="true"
		>
			{Array.from(person.display_name)[0]}
		</span>
	);
}
