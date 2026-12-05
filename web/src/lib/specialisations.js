// What a model can be designated for; the values are the API's.
export const PURPOSES = [
  { value: 'text', label: 'Text Generation', short: 'text' },
  { value: 'image', label: 'Image Generation', short: 'image' },
  { value: 'audio', label: 'Audio Generation', short: 'audio' },
  { value: 'video', label: 'Video Generation', short: 'video' },
];

export const COMPLEXITIES = [
  { value: 'low', label: 'Low' },
  { value: 'medium', label: 'Medium' },
  { value: 'high', label: 'High' },
];

/** The API's defaults for a new model. */
export const defaultSpecialisation = () => ({ purposes: ['text'], complexities: COMPLEXITIES.map((c) => c.value) });

export const isComplete = (m) => m.purposes.length > 0 && m.complexities.length > 0;
