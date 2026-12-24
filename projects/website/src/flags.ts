// A flag stands for a country and not for a language, so the name is always next to it.
// Pictures instead of emoji, because Windows has no flag emoji.
import ar from 'flag-icons/flags/4x3/arab.svg?url';
import cs from 'flag-icons/flags/4x3/cz.svg?url';
import de from 'flag-icons/flags/4x3/de.svg?url';
import en from 'flag-icons/flags/4x3/gb.svg?url';
import es from './es.svg?url';
import fr from 'flag-icons/flags/4x3/fr.svg?url';
import hi from 'flag-icons/flags/4x3/in.svg?url';
import id from 'flag-icons/flags/4x3/id.svg?url';
import it from 'flag-icons/flags/4x3/it.svg?url';
import ja from 'flag-icons/flags/4x3/jp.svg?url';
import ko from 'flag-icons/flags/4x3/kr.svg?url';
import pl from 'flag-icons/flags/4x3/pl.svg?url';
import pt from 'flag-icons/flags/4x3/br.svg?url';
import ru from 'flag-icons/flags/4x3/ru.svg?url';
import sk from 'flag-icons/flags/4x3/sk.svg?url';
import tr from 'flag-icons/flags/4x3/tr.svg?url';
import zh from 'flag-icons/flags/4x3/cn.svg?url';
import type { Language } from './i18n';

export const flags: Record<Language, string> = { en, ar, cs, de, es, fr, hi, id, it, ja, ko, pl, pt, ru, sk, tr, zh };
