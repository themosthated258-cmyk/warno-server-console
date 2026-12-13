import json, sys
VER = sys.argv[1]
divs = json.load(open(VER + '/divisions.json', encoding='utf-8'))
meta = {}
for d in divs:
    a = d.get('alliance', '')
    meta[str(d['id'])] = {'coal': 0 if 'NATO' in a else (1 if 'PACT' in a else -1),
                          'playable': 'DEFAULT' in d.get('tags', [])}
json.dump(meta, open('divisions_meta.json', 'w', encoding='utf-8'), ensure_ascii=False)
units = json.load(open(VER + '/units.json', encoding='utf-8'))
json.dump({str(u['id']): u['name'] for u in units},
          open('unit_names.json', 'w', encoding='utf-8'), ensure_ascii=False)
print('meta', len(meta), 'playable', sum(m['playable'] for m in meta.values()), 'names', len(units))