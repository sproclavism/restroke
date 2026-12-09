// Exports an easystroke gesture database (~/.easystroke/actions-*) and the
// per-application exceptions from its preferences (~/.easystroke/preferences-*)
// as JSON, for `restroke import-easystroke`.
//
// easystroke stores both as boost::serialization text archives whose layout
// depends on boost's object tracking and class bookkeeping, so instead of
// re-implementing that format this tool reads them with boost itself, using
// class definitions that serialise exactly like easystroke's (same exported
// class names, versions and field order; see actiondb.{h,cc}, gesture.{h,cc}
// and prefdb.{h,cc} in easystroke 0.6).
//
// Build:  see README.md in this directory.
// Usage:  easystroke-export ~/.easystroke/actions-0.5.6 [~/.easystroke/preferences-0.5.5] > easystroke.json

#include <fstream>
#include <iostream>
#include <list>
#include <map>
#include <set>
#include <sstream>
#include <string>
#include <vector>

#include <boost/archive/text_iarchive.hpp>
#include <boost/archive/text_oarchive.hpp>
#include <boost/serialization/export.hpp>
#include <boost/serialization/list.hpp>
#include <boost/serialization/map.hpp>
#include <boost/serialization/set.hpp>
#include <boost/serialization/shared_ptr.hpp>
#include <boost/serialization/split_member.hpp>
#include <boost/serialization/vector.hpp>
#include <boost/serialization/version.hpp>
#include <boost/shared_ptr.hpp>

// ---------------------------------------------------------------- gestures

class Stroke {
    friend class boost::serialization::access;

public:
    struct Point {
        double x = 0, y = 0;
        template <class Archive> void serialize(Archive &ar, const unsigned int version) {
            ar & x;
            ar & y;
            if (version == 0) {
                double time;
                ar & time;
            }
        }
    };
    std::vector<Point> points;
    int trigger = 0;
    int button = 0;
    unsigned int modifiers = 0;
    bool timeout = false;

private:
    template <class Archive> void serialize(Archive &ar, const unsigned int version) {
        ar & points;
        if (version == 0) return;
        ar & button;
        if (version >= 2) ar & trigger;
        if (version < 3) return;
        ar & timeout;
        if (version < 5) return;
        ar & modifiers;
    }
};
BOOST_CLASS_VERSION(Stroke, 5)
BOOST_CLASS_VERSION(Stroke::Point, 1)
BOOST_CLASS_EXPORT(Stroke)
typedef boost::shared_ptr<Stroke> RStroke;

class Action {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &, const unsigned int) {}

public:
    virtual ~Action() {}
    // Pure virtual like easystroke's Action::run(): an abstract Action is not
    // tracked by boost, which changes the archive layout.
    virtual std::string json() const = 0;
};

static std::string quote(const std::string &s) {
    std::ostringstream o;
    o << '"';
    for (unsigned char c : s) {
        switch (c) {
            case '"': o << "\\\""; break;
            case '\\': o << "\\\\"; break;
            case '\n': o << "\\n"; break;
            case '\t': o << "\\t"; break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    snprintf(buf, sizeof buf, "\\u%04x", c);
                    o << buf;
                } else {
                    o << c;
                }
        }
    }
    o << '"';
    return o.str();
}

class Command : public Action {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int) {
        ar & boost::serialization::base_object<Action>(*this);
        ar & cmd;
    }

public:
    std::string cmd;
    std::string json() const override { return "{\"type\":\"command\",\"command\":" + quote(cmd) + "}"; }
};

class ModAction : public Action {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int) {
        ar & boost::serialization::base_object<Action>(*this);
        ar & mods;
    }

public:
    unsigned int mods = 0; // GdkModifierType
    std::string json() const override { return "{\"type\":\"unknown\"}"; }
};

class SendKey : public ModAction {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int version) {
        unsigned int code;
        ar & boost::serialization::base_object<ModAction>(*this);
        ar & key;
        ar & code;
        if (version < 1) {
            bool xtest;
            ar & xtest;
        }
    }

public:
    unsigned int key = 0; // X keysym
    std::string json() const override {
        return "{\"type\":\"key\",\"keysym\":" + std::to_string(key) + ",\"mods\":" + std::to_string(mods) + "}";
    }
};
BOOST_CLASS_VERSION(SendKey, 1)

class SendText : public Action {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int) {
        ar & boost::serialization::base_object<Action>(*this);
        ar & text;
    }

public:
    std::string text;
    std::string json() const override { return "{\"type\":\"text\",\"text\":" + quote(text) + "}"; }
};

class Scroll : public ModAction {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int) {
        ar & boost::serialization::base_object<ModAction>(*this);
    }

public:
    std::string json() const override { return "{\"type\":\"scroll\",\"mods\":" + std::to_string(mods) + "}"; }
};

class Ignore : public ModAction {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int) {
        ar & boost::serialization::base_object<ModAction>(*this);
    }

public:
    std::string json() const override { return "{\"type\":\"ignore\",\"mods\":" + std::to_string(mods) + "}"; }
};

class Button : public ModAction {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int) {
        ar & boost::serialization::base_object<ModAction>(*this);
        ar & button;
    }

public:
    unsigned int button = 0;
    std::string json() const override {
        return "{\"type\":\"button\",\"button\":" + std::to_string(button) + ",\"mods\":" + std::to_string(mods) + "}";
    }
};

class Misc : public Action {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int) {
        ar & boost::serialization::base_object<Action>(*this);
        ar & type;
    }

public:
    int type = 0; // NONE, UNMINIMIZE, SHOWHIDE, DISABLE
    std::string json() const override {
        static const char *names[] = {"none", "unminimize", "show_hide", "disable"};
        return std::string("{\"type\":\"misc\",\"misc\":\"") + (type >= 0 && type < 4 ? names[type] : "?") + "\"}";
    }
};

class StrokeSet : public std::set<RStroke> {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int) {
        ar & boost::serialization::base_object<std::set<RStroke>>(*this);
    }
};

class StrokeInfo {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int version) {
        ar & strokes;
        ar & action;
        if (version == 0) return;
        ar & name;
    }

public:
    StrokeSet strokes;
    boost::shared_ptr<Action> action;
    std::string name;
};
BOOST_CLASS_VERSION(StrokeInfo, 1)

class Unique {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &, const unsigned int) {}
};

class ActionListDiff {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int version) {
        ar & deleted;
        ar & added;
        ar & name;
        ar & children;
        ar & app;
        if (version == 0) return;
        ar & order;
    }

public:
    std::set<Unique *> deleted;
    std::map<Unique *, StrokeInfo> added;
    std::string name;
    std::list<ActionListDiff> children;
    bool app = false;
    std::list<Unique *> order;
};
BOOST_CLASS_VERSION(ActionListDiff, 1)

class ActionDB {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int version) {
        if (version < 2)
            throw std::runtime_error("this is a very old easystroke database (before 0.4); open and save it once "
                                     "with a newer easystroke first");
        ar & root;
    }

public:
    ActionListDiff root;
};
BOOST_CLASS_VERSION(ActionDB, 3)

BOOST_CLASS_EXPORT(StrokeSet)
BOOST_CLASS_EXPORT(Action)
BOOST_CLASS_EXPORT(Command)
BOOST_CLASS_EXPORT(ModAction)
BOOST_CLASS_EXPORT(SendKey)
BOOST_CLASS_EXPORT(SendText)
BOOST_CLASS_EXPORT(Scroll)
BOOST_CLASS_EXPORT(Ignore)
BOOST_CLASS_EXPORT(Button)
BOOST_CLASS_EXPORT(Misc)

// --------------------------------------------------------------- preferences

class ButtonInfo {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int version) {
        ar & button;
        ar & state;
        if (version == 1) {
            int special;
            ar & special;
            return;
        }
        if (version < 3) return;
        ar & instant;
        if (version < 4) return;
        ar & click_hold;
    }

public:
    unsigned int button = 0, state = 0;
    bool instant = false, click_hold = false;
};
BOOST_CLASS_VERSION(ButtonInfo, 4)

// Only the leading fields of easystroke's PrefDB: the exceptions and the
// gesture button. Reading stops there.
class PrefDBHead {
    friend class boost::serialization::access;
    template <class Archive> void serialize(Archive &ar, const unsigned int version) {
        if (version < 11) {
            std::set<std::string> old;
            ar & old;
            for (auto &a : old) exceptions[a] = boost::shared_ptr<ButtonInfo>();
        } else {
            ar & exceptions;
        }
        if (version < 14) {
            double p;
            ar & p;
        }
        ar & button;
    }

public:
    std::map<std::string, boost::shared_ptr<ButtonInfo>> exceptions;
    ButtonInfo button;
};
BOOST_CLASS_VERSION(PrefDBHead, 18)

// ---------------------------------------------------------------- output

static int unique_id(std::map<Unique *, int> &ids, Unique *u) {
    auto it = ids.find(u);
    if (it != ids.end()) return it->second;
    int id = (int)ids.size();
    ids[u] = id;
    return id;
}

static std::string stroke_json(const Stroke &s) {
    std::ostringstream o;
    o.precision(17);
    o << "{\"button\":" << s.button << ",\"trigger\":" << s.trigger << ",\"modifiers\":" << s.modifiers
      << ",\"timeout\":" << (s.timeout ? "true" : "false") << ",\"points\":[";
    for (size_t i = 0; i < s.points.size(); i++) {
        if (i) o << ',';
        o << s.points[i].x << ',' << s.points[i].y;
    }
    o << "]}";
    return o.str();
}

static void list_json(std::ostream &o, const ActionListDiff &l, std::map<Unique *, int> &ids, int depth) {
    std::string pad(depth * 2, ' ');
    o << pad << "{\"name\":" << quote(l.name) << ",\"app\":" << (l.app ? "true" : "false") << ",\n";
    o << pad << " \"deleted\":[";
    bool first = true;
    for (Unique *u : l.deleted) {
        o << (first ? "" : ",") << unique_id(ids, u);
        first = false;
    }
    o << "],\n" << pad << " \"order\":[";
    first = true;
    for (Unique *u : l.order) {
        o << (first ? "" : ",") << unique_id(ids, u);
        first = false;
    }
    o << "],\n" << pad << " \"gestures\":[";
    first = true;
    for (auto &kv : l.added) {
        const StrokeInfo &si = kv.second;
        o << (first ? "\n" : ",\n") << pad << "  {\"id\":" << unique_id(ids, kv.first) << ",\"name\":" << quote(si.name)
          << ",\"action\":" << (si.action ? si.action->json() : "null") << ",\"strokes\":[";
        bool sfirst = true;
        for (auto &s : si.strokes) {
            if (!s) continue;
            o << (sfirst ? "" : ",") << stroke_json(*s);
            sfirst = false;
        }
        o << "]}";
        first = false;
    }
    o << "],\n" << pad << " \"children\":[";
    first = true;
    for (auto &c : l.children) {
        o << (first ? "\n" : ",\n");
        list_json(o, c, ids, depth + 2);
        first = false;
    }
    o << "]}";
}

int main(int argc, char **argv) {
    if (argc < 2 || argc > 3) {
        std::cerr << "usage: " << argv[0] << " ACTIONS_FILE [PREFERENCES_FILE] > out.json\n";
        return 2;
    }
    try {
        ActionDB db;
        {
            std::ifstream ifs(argv[1], std::ios::binary);
            if (!ifs) throw std::runtime_error(std::string("cannot open ") + argv[1]);
            boost::archive::text_iarchive ia(ifs);
            ia >> db;
        }
        std::map<Unique *, int> ids;
        std::cout << "{\"format\":\"easystroke-export/1\",\n\"root\":\n";
        list_json(std::cout, db.root, ids, 1);

        if (argc == 3) {
            PrefDBHead prefs;
            std::ifstream ifs(argv[2], std::ios::binary);
            if (!ifs) throw std::runtime_error(std::string("cannot open ") + argv[2]);
            boost::archive::text_iarchive ia(ifs);
            ia >> prefs;
            std::cout << ",\n\"button\":{\"button\":" << prefs.button.button << ",\"state\":" << prefs.button.state
                      << "},\n\"exceptions\":{";
            bool first = true;
            for (auto &kv : prefs.exceptions) {
                std::cout << (first ? "\n" : ",\n") << "  " << quote(kv.first) << ":";
                if (kv.second)
                    std::cout << "{\"button\":" << kv.second->button << ",\"state\":" << kv.second->state << "}";
                else
                    std::cout << "null";
                first = false;
            }
            std::cout << "}";
        }
        std::cout << "}\n";
    } catch (std::exception &e) {
        std::cerr << "easystroke-export: " << e.what() << "\n";
        return 1;
    }
    return 0;
}
