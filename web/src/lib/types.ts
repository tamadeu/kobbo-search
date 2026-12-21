export interface Hit {
	url: string;
	host: string;
	title: string;
	/** HTML com os termos em <b>, já escapado pelo backend */
	snippet: string;
	/** data de publicação (unix, segundos), quando a página informa */
	published?: number | null;
	/** fonte externa (ex.: "mojeek"); ausente = índice do Kobbo */
	source?: string;
}

export interface PanelPart {
	text: string;
	/** outra entidade com ficha: vira link para a busca dela */
	id?: string;
}

export interface PanelRef {
	id: string;
	label: string;
	desc: string;
}

/** Ficha da entidade (coluna da direita no desktop, topo no celular). */
export interface Panel {
	id: string;
	label: string;
	desc: string;
	kind: string;
	image: boolean;
	image_fit: 'contain' | 'cover';
	wiki_url: string;
	wikidata_url: string;
	rows: { label: string; parts: PanelPart[]; sep: string }[];
	website: { url: string; host: string } | null;
	map_url: string | null;
	others: PanelRef[];
	related: PanelRef[];
}

export interface SearchResponse {
	query: string;
	total: number;
	offset: number;
	took_ms: number;
	hits: Hit[];
	did_you_mean: string | null;
	corrected_from: string | null;
	page: number;
	pages: number;
	related: string[];
	entity: Panel | null;
	answer: { enabled: boolean; auto: boolean };
}

export interface HomeResponse {
	docs: number;
	top: string[];
	answer_enabled: boolean;
}
