export const REPOSITORY = 'https://github.com/hyperb1iss/silkprint';

export function guide(name: string): string {
  return `${REPOSITORY}/blob/main/docs/${name}.md`;
}
