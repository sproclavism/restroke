# Builds easystroke-export. Needs a C++17 compiler and boost (headers and
# libboost_serialization). Point BOOST_INCLUDE elsewhere if the headers
# aren't installed system-wide.
BOOST_INCLUDE ?= /usr/include
CXXFLAGS ?= -O2

easystroke-export: export.cpp
	$(CXX) -std=c++17 $(CXXFLAGS) -I$(BOOST_INCLUDE) export.cpp -lboost_serialization -o $@

clean:
	rm -f easystroke-export

.PHONY: clean
